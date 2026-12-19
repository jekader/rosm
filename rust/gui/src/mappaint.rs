//! The MapCSS map paint engine.
//!
//! This is the rendering half of the MapCSS port: the validator in
//! [`crate::mapcss`] evaluates the tag checker, while this module parses a
//! JOSM-style mappaint stylesheet and turns it into a per-primitive [`Style`]
//! (line, casing, fill, symbol, icon and label properties).
//!
//! Selectors, tag conditions and expressions reuse the validator's parser
//! ([`crate::mapcss::parse_selector`] and [`crate::mapcss::expr`]) so both
//! paths share one grammar. Mappaint adds what the validator does not need:
//! zoom ranges (`|z17-`), `setting(...)`/`is_prop_set(...)`/`prop(...)`
//! expressions, and the paint declarations. Child/parent selectors are parsed
//! but not evaluated when painting; the default style only uses them for
//! way-node symbol sizes, which have general fallback rules.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, OnceLock};

use egui::Color32;

use crate::mapcss::data::Tags;
use crate::mapcss::expr::{self, Expr, Value};
use crate::mapcss::{
    Base, Cond, KeyPattern, LinkCond, LinkKind, Op, Selector, TagCond, matching_brace,
    parse_selector, split_selectors, split_statements, strip_comments,
};

/// The embedded JOSM default map style (`rust/resources/styles/standard`).
pub const DEFAULT_STYLE_TEXT: &str =
    include_str!("../../resources/styles/standard/elemstyles.mapcss");

/// A small, readable style kept in the binary so the chooser always has a
/// second entry and the engine can be exercised without the big default file.
pub const MINIMAL_STYLE_TEXT: &str = r#"
/* ROSM minimal map paint style. */
way {
    width: 1;
    color: #8290a4;
}
way[highway] {
    width: 2;
    color: #ffb347;
}
way[highway=motorway] {
    width: 4;
    color: #e0803c;
    casing-width: 1;
    casing-color: #5c3a1e;
}
way[building] {
    fill-color: #6b5b4b;
    color: #c9b79c;
    width: 1;
}
way[natural=water], way[waterway=river] {
    fill-color: #326a96;
    color: #4d9bd8;
    width: 2;
}
way[leisure=park], way[landuse=grass] {
    fill-color: #3f6b3a;
}
node {
    symbol-size: 3;
    symbol-shape: circle;
    symbol-fill-color: #ffbe50;
}
node[place], node[tourism] {
    icon-image: "presets/misc/contact.svg";
    text: auto;
    text-color: #f0f0f0;
    font-size: 12;
}
way[highway][name] {
    text: auto;
    text-color: #ffffff;
    font-size: 10;
    text-halo-color: #000000;
    text-halo-radius: 1;
}
"#;

/// Geometry facts a selector needs beyond the tags.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Geometry {
    pub closed: bool,
    pub area_style: bool,
    pub selected: bool,
    /// A node referenced by more than one way (`node:connection`).
    pub connection: bool,
}

impl Geometry {
    /// The JOSM default style's area keys, as used by `:areaStyle`.
    pub fn for_tags(tags: &Tags, closed: bool) -> Self {
        const AREA_KEYS: &[&str] = &[
            "building",
            "building:part",
            "landuse",
            "leisure",
            "natural",
            "amenity",
            "shop",
            "tourism",
            "place",
            "area:highway",
            "man_made",
            "cemetery",
            "military",
            "power",
            "public_transport",
            "room",
            "ruins",
            "water",
            "waterway",
            "boundary",
        ];
        let area_style = closed
            && tags.get("area").is_none_or(|value| value != "no")
            && AREA_KEYS.iter().any(|key| tags.contains_key(*key));
        Self {
            closed,
            area_style,
            selected: false,
            connection: false,
        }
    }
}

/// One paint declaration (`width: 2`, `set icon_z17`, …) in source order.
#[derive(Clone, Debug)]
enum Action {
    Set(String, String),
    SetClass(String),
}

/// A rule that can paint, with its selectors and ordered declarations.
#[derive(Clone, Debug)]
struct StyleRule {
    selectors: Vec<Selector>,
    actions: Vec<Action>,
}

/// A neighbouring primitive a child/parent selector can be tested against.
#[derive(Clone, Debug)]
pub struct LinkNeighbor<'a> {
    pub kind: PrimKind,
    pub tags: &'a Tags,
    /// Member role (empty for way nodes).
    pub role: &'a str,
    /// Zero-based position among the parent's children.
    pub index: usize,
    pub count: usize,
    /// This neighbour's own parents/children, filled for nested selectors.
    pub parents: Vec<LinkNeighbor<'a>>,
    pub children: Vec<LinkNeighbor<'a>>,
}

/// Parent (referrer) and child (member) summaries for one primitive. Paint
/// rules only need one level of `>`/`<`, which is what the default style uses.
#[derive(Clone, Copy, Debug, Default)]
pub struct Links<'a> {
    pub parents: &'a [LinkNeighbor<'a>],
    pub children: &'a [LinkNeighbor<'a>],
}

/// Which primitive kinds need parent/child summaries for link selectors.
#[derive(Clone, Copy, Debug, Default)]
struct LinkNeeds {
    parents: [bool; 3],
    children: [bool; 3],
}

/// One `setting::name { … }` the stylesheet exposes to `setting("name")`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StyleSetting {
    pub name: String,
    /// The `label: tr("…")` text shown by the settings panel.
    pub label: String,
    pub default: bool,
}

/// A parsed mappaint stylesheet plus a tag-key index so rendering a frame does
/// not test every rule against every primitive.
#[derive(Clone, Debug, Default)]
pub struct StyleSheet {
    /// The settings the stylesheet declares, in source order.
    pub settings: Vec<StyleSetting>,
    /// The value of each setting before any user override.
    setting_defaults: HashMap<String, bool>,
    rules: Vec<StyleRule>,
    /// Rule indices whose first tag condition requires this literal key.
    by_key: HashMap<String, Vec<usize>>,
    /// Rules without an indexable tag condition.
    general: Vec<usize>,
    /// Directions the stylesheet's `>`/`<` selectors actually need.
    link_needs: LinkNeeds,
    /// Deepest `>`/`<` chain in the stylesheet (0 without links).
    link_depth: usize,
}

impl StyleSheet {
    pub fn parse(text: &str) -> Self {
        let text = strip_comments(text);
        let mut sheet = Self::default();
        let mut position = 0;
        while let Some(open) = text[position..].find('{') {
            let open = position + open;
            let selector_text = text[position..open].trim();
            let Some(close) = matching_brace(&text, open) else {
                break;
            };
            let block = &text[open + 1..close];
            position = close + 1;

            if let Some(name) = selector_text.strip_prefix("setting::") {
                let name = name.trim().to_owned();
                if name.is_empty() {
                    continue;
                }
                let mut default = false;
                let mut label = String::new();
                for statement in split_statements(block) {
                    let Some((key, value)) = statement.trim().split_once(':') else {
                        continue;
                    };
                    match key.trim() {
                        "default" => default = value.trim() == "true",
                        "label" => label = setting_label(value),
                        _ => {}
                    }
                }
                if label.is_empty() {
                    label.clone_from(&name);
                }
                sheet.setting_defaults.insert(name.clone(), default);
                sheet.settings.push(StyleSetting {
                    name,
                    label,
                    default,
                });
                continue;
            }
            if selector_text.is_empty()
                || selector_text.starts_with('@')
                || selector_text == "meta"
                || selector_text == "canvas"
            {
                continue;
            }

            let actions: Vec<Action> = split_statements(block)
                .into_iter()
                .filter_map(parse_action)
                .collect();
            let selectors: Vec<Selector> = split_selectors(selector_text)
                .into_iter()
                .filter_map(parse_selector)
                .collect();
            if selectors.is_empty() || actions.is_empty() {
                continue;
            }
            let index = sheet.rules.len();
            for selector in &selectors {
                match required_key(selector) {
                    Some(key) => sheet
                        .by_key
                        .entry(key.to_owned())
                        .or_default()
                        .push(index),
                    None => sheet.general.push(index),
                }
            }
            sheet.note_link_needs(&selectors);
            sheet.link_depth = sheet
                .link_depth
                .max(selectors.iter().map(selector_link_depth).max().unwrap_or(0));
            sheet.rules.push(StyleRule { selectors, actions });
        }
        sheet
    }

    /// Records whether a link selector needs a primitive's parents or its
    /// children, so a frame only builds the summaries the style can use.
    fn note_link_needs(&mut self, selectors: &[Selector]) {
        for selector in selectors {
            let Selector::Link(link) = selector else {
                continue;
            };
            let kinds: &[PrimKind] = match link_right_prim(&link.right) {
                Some(PrimKind::Node) => &[PrimKind::Node],
                Some(PrimKind::Way) => &[PrimKind::Way],
                Some(PrimKind::Relation) => &[PrimKind::Relation],
                None => &[PrimKind::Node, PrimKind::Way, PrimKind::Relation],
            };
            for kind in kinds {
                let slot = *kind as usize;
                match link.kind {
                    LinkKind::Child => self.link_needs.parents[slot] = true,
                    LinkKind::Parent => self.link_needs.children[slot] = true,
                    // Spatial selectors are validator-only; paint styles do
                    // not need a link index for them.
                    LinkKind::SubsetOrEqual
                    | LinkKind::SupersetOrEqual
                    | LinkKind::Crossing => {}
                }
            }
        }
    }

    /// Whether paint rules for `prim` test any of its parents (`X > prim`).
    pub fn needs_parent_links(&self, prim: PrimKind) -> bool {
        self.link_needs.parents[prim as usize]
    }

    /// Whether paint rules for `prim` test any of its children (`prim > X`).
    pub fn needs_child_links(&self, prim: PrimKind) -> bool {
        self.link_needs.children[prim as usize]
    }

    /// The deepest `>`/`<` chain in the stylesheet, so the map only builds
    /// nested neighbour summaries when a rule actually uses them.
    pub fn link_depth(&self) -> usize {
        self.link_depth
    }

    /// Evaluates the cascade for one primitive. Rules apply in source order;
    /// `set` classes and earlier properties are visible to later rules.
    #[cfg(test)]
    pub fn evaluate(&self, prim: PrimKind, tags: &Tags, geometry: Geometry, zoom: f64) -> Style {
        self.evaluate_with_links(prim, tags, geometry, zoom, Links::default())
    }

    /// Evaluates the cascade with parent/child summaries for `>` and `<`
    /// paint selectors.
    #[cfg(test)]
    pub fn evaluate_with_links(
        &self,
        prim: PrimKind,
        tags: &Tags,
        geometry: Geometry,
        zoom: f64,
        links: Links<'_>,
    ) -> Style {
        self.evaluate_with_links_and_settings(
            prim,
            tags,
            geometry,
            zoom,
            links,
            &self.setting_defaults,
        )
    }

    /// The value of one setting before user overrides.
    pub fn setting(&self, name: &str) -> Option<&StyleSetting> {
        self.settings.iter().find(|setting| setting.name == name)
    }

    /// A fresh map of every declared setting at its default.
    pub fn default_setting_values(&self) -> HashMap<String, bool> {
        self.setting_defaults.clone()
    }

    /// Evaluates the cascade with the style's declared settings replaced by
    /// the user's values.
    pub(crate) fn evaluate_with_links_and_settings(
        &self,
        prim: PrimKind,
        tags: &Tags,
        geometry: Geometry,
        zoom: f64,
        links: Links<'_>,
        setting_values: &HashMap<String, bool>,
    ) -> Style {
        let mut style = Style::default();
        let mut classes = HashSet::new();

        let mut candidates = self.general.clone();
        for (key, _) in tags.iter() {
            if let Some(indices) = self.by_key.get(key) {
                candidates.extend(indices);
            }
        }
        candidates.sort_unstable();
        candidates.dedup();

        for index in candidates {
            let rule = &self.rules[index];
            let matched = rule.selectors.iter().any(|selector| {
                selector_matches(
                    selector,
                    prim,
                    tags,
                    geometry,
                    zoom,
                    setting_values,
                    &classes,
                    &style.props,
                    links,
                )
            });
            if !matched {
                continue;
            }
            for action in &rule.actions {
                match action {
                    Action::Set(key, value) => style.set(key, value),
                    Action::SetClass(name) => {
                        classes.insert(name.clone());
                    }
                }
            }
        }
        style.classes = classes;
        style
    }
}

/// The kind of primitive under evaluation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrimKind {
    Node,
    Way,
    Relation,
}

impl PrimKind {
    fn matches(self, base: Base) -> bool {
        matches!(
            (base, self),
            (Base::Any, _)
                | (Base::Area, _)
                | (Base::Node, PrimKind::Node)
                | (Base::Way, PrimKind::Way)
                | (Base::Relation, PrimKind::Relation)
        )
    }
}

fn parse_action(statement: String) -> Option<Action> {
    let statement = statement.trim();
    if statement.is_empty() {
        return None;
    }
    if let Some(rest) = statement.strip_prefix("set ") {
        let name = rest
            .trim()
            .trim_start_matches('.')
            .split(['=', ';'])
            .next()
            .unwrap_or("")
            .trim();
        return (!name.is_empty()).then(|| Action::SetClass(name.to_owned()));
    }
    let (key, value) = statement.split_once(':')?;
    let key = key.trim();
    if key.is_empty()
        || key.starts_with("throw")
        || matches!(key, "group" | "suggestAlternative" | "fixAdd" | "fixRemove" | "fixChangeKey" | "fixDeleteObject")
    {
        return None;
    }
    Some(Action::Set(key.to_owned(), value.trim().to_owned()))
}

/// Unwraps `label: tr("…")` (or a plain `"…"`) into its display text.
fn setting_label(value: &str) -> String {
    let mut text = value.trim();
    if let Some(inner) = text
        .strip_prefix("tr(")
        .and_then(|rest| rest.strip_suffix(')'))
    {
        text = inner.trim();
    }
    text.trim_matches(['"', '\'']).to_owned()
}

/// The first tag condition that can narrow the candidate rules for a key.
fn required_key(selector: &Selector) -> Option<&str> {
    let Selector::General(general) = selector else {
        return None;
    };
    general.conditions.iter().find_map(|condition| match condition {
        Cond::Tag(TagCond::Key {
            key: KeyPattern::Literal(key),
            negated: false,
            ..
        }) => Some(key.as_str()),
        Cond::Tag(TagCond::Compare {
            key: KeyPattern::Literal(key),
            ..
        }) => Some(key.as_str()),
        _ => None,
    })
}

/// The number of `>`/`<` operators in a selector chain.
fn selector_link_depth(selector: &Selector) -> usize {
    match selector {
        Selector::General(_) => 0,
        Selector::Link(link) => {
            1 + selector_link_depth(&link.left).max(selector_link_depth(&link.right))
        }
    }
}

/// The primitive kind a general selector is rooted at, or `None` for `*`/area.
fn link_right_prim(selector: &Selector) -> Option<PrimKind> {
    match selector {
        Selector::General(general) => match general.base {
            Base::Node => Some(PrimKind::Node),
            Base::Way => Some(PrimKind::Way),
            Base::Relation => Some(PrimKind::Relation),
            Base::Any | Base::Area => None,
        },
        Selector::Link(link) => link_right_prim(&link.right),
    }
}

#[allow(clippy::too_many_arguments)]
fn selector_matches(
    selector: &Selector,
    prim: PrimKind,
    tags: &Tags,
    geometry: Geometry,
    zoom: f64,
    settings: &HashMap<String, bool>,
    classes: &HashSet<String>,
    props: &BTreeMap<String, String>,
    links: Links<'_>,
) -> bool {
    let general = match selector {
        Selector::General(general) => general,
        Selector::Link(link) => {
            // The right-hand side (the primitive itself) must match first.
            if !selector_matches(
                &link.right, prim, tags, geometry, zoom, settings, classes, props, links,
            ) {
                return false;
            }
            let candidates = match link.kind {
                LinkKind::Child => links.parents,
                LinkKind::Parent => links.children,
                LinkKind::SubsetOrEqual
                | LinkKind::SupersetOrEqual
                | LinkKind::Crossing => return false,
            };
            return candidates.iter().any(|neighbor| {
                neighbor_matches(&link.left, neighbor, zoom, settings, &link.link)
            });
        }
    };
    if !prim.matches(general.base) {
        return false;
    }
    if general.base == Base::Area
        && !(geometry.closed
            && geometry.area_style
            && matches!(prim, PrimKind::Way | PrimKind::Relation))
    {
        return false;
    }
    if let Some(range) = general.zoom
        && !(range.min.is_none_or(|min| zoom >= min) && range.max.is_none_or(|max| zoom <= max))
    {
        return false;
    }
    general.conditions.iter().all(|condition| match condition {
        Cond::Tag(condition) => condition.matches(tags),
        Cond::Class { name, negated } => classes.contains(name) != *negated,
        Cond::Pseudo { name, negated } => pseudo_matches(name, prim, tags, geometry) != *negated,
        Cond::Expr(expression) => eval_expr(expression, tags, settings, props).truthy(),
    })
}

/// Matches a selector against a neighbour, recursing through nested `>`/`<`
/// chains. `conditions` belong to the link that produced `neighbor`.
fn neighbor_matches(
    selector: &Selector,
    neighbor: &LinkNeighbor<'_>,
    zoom: f64,
    settings: &HashMap<String, bool>,
    conditions: &[LinkCond],
) -> bool {
    let matches = match selector {
        Selector::General(general) => {
            neighbor_general_matches(general, neighbor, zoom, settings)
        }
        Selector::Link(link) => {
            if !neighbor_matches(&link.right, neighbor, zoom, settings, &[]) {
                return false;
            }
            let candidates = match link.kind {
                LinkKind::Child => &neighbor.parents,
                LinkKind::Parent => &neighbor.children,
                LinkKind::SubsetOrEqual
                | LinkKind::SupersetOrEqual
                | LinkKind::Crossing => return false,
            };
            candidates.iter().any(|candidate| {
                neighbor_matches(&link.left, candidate, zoom, settings, &link.link)
            })
        }
    };
    matches
        && conditions.iter().all(|condition| match condition {
            LinkCond::Role { op, role } => compare_string(op, neighbor.role, role),
            LinkCond::Index { op, expected } => {
                let actual = if expected.strip_prefix('-').is_some() {
                    neighbor.index as i64 - neighbor.count as i64
                } else {
                    neighbor.index as i64 + 1
                };
                let expected = expected.parse::<i64>().unwrap_or(i64::MIN);
                match op {
                    Op::Eq => actual == expected,
                    Op::Ne => actual != expected,
                    Op::Greater => actual > expected,
                    Op::GreaterEq => actual >= expected,
                    Op::Less => actual < expected,
                    Op::LessEq => actual <= expected,
                    _ => false,
                }
            }
            LinkCond::Pseudo { name, negated } => {
                let geometry = Geometry::for_tags(neighbor.tags, false);
                pseudo_matches(name, neighbor.kind, neighbor.tags, geometry) != *negated
            }
        })
}

fn neighbor_general_matches(
    general: &crate::mapcss::GeneralSelector,
    neighbor: &LinkNeighbor<'_>,
    zoom: f64,
    settings: &HashMap<String, bool>,
) -> bool {
    if !neighbor.kind.matches(general.base) {
        return false;
    }
    if let Some(range) = general.zoom
        && !(range.min.is_none_or(|min| zoom >= min) && range.max.is_none_or(|max| zoom <= max))
    {
        return false;
    }
    general.conditions.iter().all(|condition| match condition {
        Cond::Tag(condition) => condition.matches(neighbor.tags),
        Cond::Class { .. } => false,
        Cond::Pseudo { name, negated } => {
            let geometry = Geometry::for_tags(neighbor.tags, false);
            pseudo_matches(name, neighbor.kind, neighbor.tags, geometry) != *negated
        }
        Cond::Expr(expression) => {
            eval_expr(expression, neighbor.tags, settings, &BTreeMap::new()).truthy()
        }
    })
}

fn compare_string(op: &Op, actual: &str, expected: &str) -> bool {
    match op {
        Op::Eq => actual == expected,
        Op::Ne => actual != expected,
        Op::Regex => actual.contains(expected),
        Op::NRegex => !actual.contains(expected),
        _ => false,
    }
}

fn pseudo_matches(name: &str, _prim: PrimKind, tags: &Tags, geometry: Geometry) -> bool {
    match name.to_lowercase().replace(['-', '_'], "").as_str() {
        "tagged" => tags.iter().any(|(key, _)| !crate::mapcss::data::is_uninteresting_key(key)),
        "closed" | "closed2" => geometry.closed,
        "areastyle" => geometry.area_style,
        "new" | "modified" => false,
        "selected" => geometry.selected,
        "connection" => geometry.connection,
        // These need referrer links; they are left for the validator pass.
        "unconnected" => false,
        _ => false,
    }
}

/// A MapCSS expression as used by mappaint selectors and `text: eval(...)`.
fn eval_expr(
    expression: &Expr,
    tags: &Tags,
    settings: &HashMap<String, bool>,
    props: &BTreeMap<String, String>,
) -> Value {
    match expression {
        Expr::Literal(value) => value.clone(),
        Expr::Call(name, args) => eval_call(name, args, tags, settings, props),
    }
}

fn string_arg(
    args: &[Expr],
    index: usize,
    tags: &Tags,
    settings: &HashMap<String, bool>,
    props: &BTreeMap<String, String>,
) -> Option<String> {
    args.get(index)
        .and_then(|arg| eval_expr(arg, tags, settings, props).as_string())
}

fn eval_call(
    name: &str,
    args: &[Expr],
    tags: &Tags,
    settings: &HashMap<String, bool>,
    props: &BTreeMap<String, String>,
) -> Value {
    match name {
        "and" => Value::Bool(
            args.iter()
                .all(|arg| eval_expr(arg, tags, settings, props).as_bool() == Some(true)),
        ),
        "or" => Value::Bool(
            args.iter()
                .any(|arg| eval_expr(arg, tags, settings, props).as_bool() == Some(true)),
        ),
        "not" => Value::Bool(
            args.first()
                .is_some_and(|arg| eval_expr(arg, tags, settings, props).as_bool() != Some(true)),
        ),
        "cond" => {
            if args
                .first()
                .is_some_and(|arg| eval_expr(arg, tags, settings, props).as_bool() == Some(true))
            {
                args.get(1)
                    .map(|arg| eval_expr(arg, tags, settings, props))
                    .unwrap_or(Value::Null)
            } else {
                args.get(2)
                    .map(|arg| eval_expr(arg, tags, settings, props))
                    .unwrap_or(Value::Null)
            }
        }
        "setting" => {
            let Some(setting) = string_arg(args, 0, tags, settings, props) else {
                return Value::Bool(false);
            };
            Value::Bool(settings.get(&setting).copied().unwrap_or(true))
        }
        "is_prop_set" => {
            let Some(key) = string_arg(args, 0, tags, settings, props) else {
                return Value::Bool(false);
            };
            // The optional second argument is a cascade layer name, which the
            // flat render cascade does not distinguish.
            Value::Bool(props.get(&key).is_some_and(|value| value != "none"))
        }
        "prop" => {
            let Some(key) = string_arg(args, 0, tags, settings, props) else {
                return Value::Null;
            };
            // `prop(key)` / `prop(key, layer)`: a missing property is null.
            props
                .get(&key)
                .filter(|value| *value != "default")
                .map(|value| Value::Str(value.clone()))
                .unwrap_or(Value::Null)
        }
        "tag" => {
            let Some(key) = string_arg(args, 0, tags, settings, props) else {
                return Value::Null;
            };
            tags.get(&key)
                .map(|value| Value::Str(value.to_owned()))
                .unwrap_or(Value::Null)
        }
        "has_tag_key" => Value::Bool(
            string_arg(args, 0, tags, settings, props).is_some_and(|key| tags.contains_key(&key)),
        ),
        "number_of_tags" => Value::Num(tags.len() as f64),
        "concat" => Value::Str(
            args.iter()
                .map(|arg| eval_expr(arg, tags, settings, props).as_string().unwrap_or_default())
                .collect(),
        ),
        "length" => Value::Num(
            string_arg(args, 0, tags, settings, props)
                .map(|text| text.chars().count() as f64)
                .unwrap_or(0.0),
        ),
        "JOSM_pref" => args
            .get(1)
            .map(|arg| eval_expr(arg, tags, settings, props))
            .unwrap_or(Value::Null),
        "equal" | "not_equal" | "greater" | "less" | "greater_equal" | "less_equal" => {
            let left = args.first().map(|arg| eval_expr(arg, tags, settings, props));
            let right = args.get(1).map(|arg| eval_expr(arg, tags, settings, props));
            let Some((left, right)) = left.zip(right) else {
                return Value::Bool(false);
            };
            let result = match name {
                "equal" => values_equal(&left, &right),
                "not_equal" => !values_equal(&left, &right),
                _ => {
                    let (Some(left), Some(right)) = (left.as_number(), right.as_number()) else {
                        return Value::Bool(false);
                    };
                    match name {
                        "greater" => left > right,
                        "less" => left < right,
                        "greater_equal" => left >= right,
                        _ => left <= right,
                    }
                }
            };
            Value::Bool(result)
        }
        "plus" | "minus" | "times" | "divided_by" | "mod" => {
            let (Some(left), Some(right)) = (
                args.first().and_then(|arg| eval_expr(arg, tags, settings, props).as_number()),
                args.get(1).and_then(|arg| eval_expr(arg, tags, settings, props).as_number()),
            ) else {
                return Value::Null;
            };
            let value = match name {
                "plus" => left + right,
                "minus" => left - right,
                "times" => left * right,
                "divided_by" => {
                    if right == 0.0 {
                        return Value::Null;
                    }
                    left / right
                }
                _ => {
                    if right == 0.0 {
                        return Value::Null;
                    }
                    left % right
                }
            };
            Value::Num(value)
        }
        _ => Value::Null,
    }
}

fn values_equal(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::Num(a), Value::Num(b)) => a == b,
        (Value::Bool(a), Value::Bool(b)) => a == b,
        (Value::Null, Value::Null) => true,
        _ => left.as_string() == right.as_string(),
    }
}

/// A resolved text label declaration.
#[derive(Clone, Debug)]
pub enum TextValue {
    None,
    Auto,
    Key(String),
    Eval(Expr),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SymbolShape {
    #[default]
    Circle,
    Square,
    None,
}

/// Where a `repeat-image` pattern sits relative to the way line.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RepeatAlign {
    Top,
    #[default]
    Center,
    Bottom,
}

/// The paint properties of one primitive after the cascade.
#[derive(Clone, Debug)]
pub struct Style {
    pub line_color: Option<Color32>,
    pub line_width: f32,
    pub line_dashes: Option<Vec<f32>>,
    pub casing_color: Option<Color32>,
    pub casing_width: f32,
    pub casing_dashes: Option<Vec<f32>>,
    pub fill_color: Option<Color32>,
    pub fill_opacity: f32,
    /// Width of the band drawn inside an area edge by partial fill, in points.
    pub fill_extent: f32,
    /// Partial fill falls back to a plain fill above this band/area ratio.
    pub fill_extent_threshold: f32,
    /// An SVG tiled along a line (`repeat-image`).
    pub repeat_image: Option<String>,
    pub repeat_image_align: RepeatAlign,
    pub repeat_image_offset: f32,
    pub opacity: f32,
    pub icon: Option<String>,
    pub icon_opacity: f32,
    pub symbol_shape: SymbolShape,
    pub symbol_size: f32,
    pub symbol_fill: Option<Color32>,
    pub symbol_stroke: Option<Color32>,
    pub symbol_stroke_width: f32,
    pub text: TextValue,
    pub text_color: Option<Color32>,
    pub font_size: f32,
    pub halo_color: Option<Color32>,
    pub halo_radius: f32,
    pub text_offset: (f32, f32),
    pub text_along_line: bool,
    pub z_index: f32,
    /// Every declaration applied so far, for `prop()`/`is_prop_set()`.
    pub props: BTreeMap<String, String>,
    pub classes: HashSet<String>,
}

impl Style {
    /// A greyed-out copy for the Filter dialog's disable mode: same geometry
    /// and widths, no icons, patterns or colourful fills.
    pub fn dimmed(&self) -> Self {
        let grey = Color32::from_gray(126);
        let mut style = self.clone();
        style.line_color = Some(grey);
        style.casing_color = None;
        if style.fill_color.is_some() {
            style.fill_color = Some(grey);
            style.fill_opacity = (style.fill_opacity * 0.55).min(0.55);
        }
        style.icon = None;
        style.repeat_image = None;
        if style.symbol_fill.is_some() {
            style.symbol_fill = Some(grey);
        }
        if style.symbol_stroke.is_some() {
            style.symbol_stroke = Some(Color32::from_gray(90));
        }
        style.text_color = Some(grey);
        style.opacity = 0.9;
        style
    }
}

impl Style {
    /// Paints `top` over `self`, the MapPaint dialog's style stacking. A
    /// declaration the upper style does not set leaves the lower one visible.
    pub fn overlay(&mut self, top: &Style) {
        if top.line_color.is_some() {
            self.line_color = top.line_color;
        }
        if top.line_width > 0.0 {
            self.line_width = top.line_width;
            self.line_dashes = top.line_dashes.clone();
        }        if top.casing_color.is_some() || top.casing_width > 0.0 {
            if top.casing_color.is_some() {
                self.casing_color = top.casing_color;
            }
            if top.casing_width > 0.0 {
                self.casing_width = top.casing_width;
                self.casing_dashes = top.casing_dashes.clone();
            }
        }
        if top.fill_color.is_some() {
            self.fill_color = top.fill_color;
            self.fill_opacity = top.fill_opacity;
            self.fill_extent = top.fill_extent;
            self.fill_extent_threshold = top.fill_extent_threshold;
        }
        if top.repeat_image.is_some() {
            self.repeat_image = top.repeat_image.clone();
            self.repeat_image_align = top.repeat_image_align;
            self.repeat_image_offset = top.repeat_image_offset;
        }
        if top.opacity != 1.0 {
            self.opacity *= top.opacity;
        }
        if top.icon.is_some() {
            self.icon = top.icon.clone();
            self.icon_opacity = top.icon_opacity;
        }
        if top.symbol_size > 0.0 || top.symbol_fill.is_some() {
            if top.symbol_size > 0.0 {
                self.symbol_size = top.symbol_size;
                self.symbol_shape = top.symbol_shape;
                self.symbol_stroke = top.symbol_stroke;
                self.symbol_stroke_width = top.symbol_stroke_width;
            }
            if top.symbol_fill.is_some() {
                self.symbol_fill = top.symbol_fill;
            }
        }
        if !matches!(top.text, TextValue::None) {
            self.text = top.text.clone();
            self.text_color = top.text_color;
            self.font_size = top.font_size;
            self.halo_color = top.halo_color;
            self.halo_radius = top.halo_radius;
            self.text_offset = top.text_offset;
            self.text_along_line = top.text_along_line;
        }
        if top.z_index != 0.0 {
            self.z_index = top.z_index;
        }
        self.props.extend(top.props.clone());
        self.classes.extend(top.classes.iter().cloned());
    }

    /// The accent mark that shows an object is selected. It only carries line
    /// properties: merging it with [`Style::overlay`] must never hide the
    /// object's fill, icon or label.
    pub fn selection_mark(accent: Color32, width: f32) -> Style {
        Style {
            line_color: Some(accent),
            line_width: width,
            ..Style::default()
        }
    }

    /// This style with the selection accent merged over it. The outline is
    /// thicker than the object's own line and keeps every other property,
    /// including a filled area's fill colour.
    pub fn selected(&self, accent: Color32) -> Style {
        let width = (self.line_width + 2.0).max(3.0);
        let mut style = self.clone();
        style.overlay(&Style::selection_mark(accent, width));
        style
    }
}

impl Default for Style {
    fn default() -> Self {
        Self {
            line_color: None,
            line_width: 0.0,
            line_dashes: None,
            casing_color: None,
            casing_width: 0.0,
            casing_dashes: None,
            fill_color: None,
            fill_opacity: 1.0,
            fill_extent: 0.0,
            fill_extent_threshold: 1.0,
            repeat_image: None,
            repeat_image_align: RepeatAlign::Center,
            repeat_image_offset: 0.0,
            opacity: 1.0,
            icon: None,
            icon_opacity: 1.0,
            symbol_shape: SymbolShape::Circle,
            symbol_size: 0.0,
            symbol_fill: None,
            symbol_stroke: None,
            symbol_stroke_width: 1.0,
            text: TextValue::None,
            text_color: None,
            font_size: 10.0,
            halo_color: None,
            halo_radius: 0.0,
            text_offset: (0.0, 0.0),
            text_along_line: false,
            z_index: 0.0,
            props: BTreeMap::new(),
            classes: HashSet::new(),
        }
    }
}

impl Style {
    /// Applies one `key: value` declaration, in source order.
    pub fn set(&mut self, key: &str, value: &str) {
        let value = value.trim().trim_end_matches(';').trim();
        if value.is_empty() {
            return;
        }
        self.props.insert(key.to_owned(), value.to_owned());
        match key {
            "width" => self.line_width = set_width(value, self.line_width),
            "color" => self.line_color = parse_color(value),
            "dashes" => self.line_dashes = parse_dashes(value),
            "casing-width" => self.casing_width = set_width(value, self.casing_width),
            "casing-color" => self.casing_color = parse_color(value),
            "casing-dashes" => self.casing_dashes = parse_dashes(value),
            "fill-color" => self.fill_color = parse_color(value),
            "fill-opacity" => self.fill_opacity = parse_number(value, self.fill_opacity),
            "fill-extent" => self.fill_extent = parse_number(value, self.fill_extent),
            "fill-extent-threshold" => {
                self.fill_extent_threshold =
                    parse_number_expression(value, self.fill_extent_threshold)
            }
            "repeat-image" => {
                self.repeat_image = parse_name(value).filter(|name| name != "none");
            }
            "repeat-image-align" => {
                self.repeat_image_align = match value {
                    "top" => RepeatAlign::Top,
                    "bottom" => RepeatAlign::Bottom,
                    _ => RepeatAlign::Center,
                }
            }
            "repeat-image-offset" => {
                self.repeat_image_offset = parse_number(value, self.repeat_image_offset)
            }
            "opacity" => self.opacity = parse_number(value, self.opacity),
            "icon-image" => {
                self.icon = parse_name(value).filter(|name| name != "none");
            }
            "icon-opacity" => self.icon_opacity = parse_number(value, 1.0),
            "symbol-shape" => {
                self.symbol_shape = match value {
                    "none" => SymbolShape::None,
                    "square" => SymbolShape::Square,
                    _ => SymbolShape::Circle,
                }
            }
            "symbol-size" => self.symbol_size = parse_number(value, self.symbol_size),
            "symbol-fill-color" => self.symbol_fill = parse_color(value),
            "symbol-stroke-color" => self.symbol_stroke = parse_color(value),
            "symbol-stroke-width" => {
                self.symbol_stroke_width = parse_number(value, self.symbol_stroke_width)
            }
            "text" => self.text = parse_text(value),
            "text-color" => self.text_color = parse_color(value),
            "font-size" => self.font_size = parse_number(value, self.font_size),
            "text-halo-color" => self.halo_color = parse_color(value),
            "text-halo-radius" => self.halo_radius = parse_number(value, self.halo_radius),
            "text-offset-x" => self.text_offset.0 = parse_number(value, 0.0),
            "text-offset-y" => self.text_offset.1 = parse_number(value, 0.0),
            "text-position" => self.text_along_line = value == "line",
            "z-index" | "major-z-index" | "object-z-index" => {
                self.z_index = parse_number(value, self.z_index)
            }
            _ => {}
        }
    }

    /// Resolves `text: auto`/`tag(...)` to a label for these tags.
    pub fn label(&self, tags: &Tags) -> Option<String> {
        let label = match &self.text {
            TextValue::None => return None,
            TextValue::Auto => ["name", "int_name", "loc_name", "ref", "addr:housenumber"]
                .iter()
                .find_map(|key| tags.get(key))
                .map(str::to_owned)?,
            TextValue::Key(key) => tags.get(key).map(str::to_owned)?,
            TextValue::Eval(expression) => {
                eval_expr(expression, tags, &HashMap::new(), &self.props).as_string()?
            }
        };
        (!label.trim().is_empty()).then_some(label)
    }

    pub fn has_paint(&self) -> bool {
        self.fill_color.is_some()
            || self.line_color.is_some()
            || self.icon.is_some()
            || self.symbol_size > 0.0
            || !matches!(self.text, TextValue::None)
    }

    /// Fills paint properties the relation style left unset from a member
    /// way's style. Multipolygon relations usually carry only the area tags,
    /// while the line and casing come from the tagged outer way.
    pub fn merge_missing_from(&mut self, other: &Style) {
        if self.fill_color.is_none() {
            self.fill_color = other.fill_color;
            self.fill_opacity = other.fill_opacity;
            self.fill_extent = other.fill_extent;
            self.fill_extent_threshold = other.fill_extent_threshold;
        }
        if self.repeat_image.is_none() {
            self.repeat_image = other.repeat_image.clone();
            self.repeat_image_align = other.repeat_image_align;
            self.repeat_image_offset = other.repeat_image_offset;
        }
        if self.line_color.is_none() {
            self.line_color = other.line_color;
            self.line_width = other.line_width;
            self.line_dashes = other.line_dashes.clone();
        }
        if self.casing_color.is_none() {
            self.casing_color = other.casing_color;
            self.casing_width = other.casing_width;
            self.casing_dashes = other.casing_dashes.clone();
        }
        if matches!(self.text, TextValue::None) {
            self.text = other.text.clone();
        }
        if self.text_color.is_none() {
            self.text_color = other.text_color;
            self.halo_color = other.halo_color;
            self.halo_radius = other.halo_radius;
        }
        if self.z_index == 0.0 {
            self.z_index = other.z_index;
        }
    }
}

fn parse_name(value: &str) -> Option<String> {
    let value = value.trim();
    let value = value
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
        .or_else(|| value.strip_prefix('\'').and_then(|rest| rest.strip_suffix('\'')))
        .unwrap_or(value);
    (!value.is_empty()).then(|| value.to_owned())
}

fn parse_text(value: &str) -> TextValue {
    match value {
        "none" => TextValue::None,
        "auto" => TextValue::Auto,
        _ => {
            if let Some(expression) = value.strip_prefix("eval(").and_then(|rest| rest.strip_suffix(')'))
                && let Some(parsed) = expr::parse(expression)
            {
                return TextValue::Eval(parsed);
            }
            if value.contains('(')
                && let Some(parsed) = expr::parse(value)
            {
                return TextValue::Eval(parsed);
            }
            parse_name(value)
                .map(TextValue::Key)
                .unwrap_or(TextValue::None)
        }
    }
}

fn set_width(value: &str, current: f32) -> f32 {
    if value == "default" {
        return 1.0;
    }
    if let Some(rest) = value.strip_prefix('+') {
        let base = if current > 0.0 { current } else { 1.0 };
        return base + rest.trim().parse::<f32>().unwrap_or(0.0);
    }
    if let Some(rest) = value.strip_prefix('-') {
        let base = if current > 0.0 { current } else { 1.0 };
        return (base - rest.trim().parse::<f32>().unwrap_or(0.0)).max(0.0);
    }
    value.parse::<f32>().unwrap_or(current)
}

fn parse_number(value: &str, default: f32) -> f32 {
    value.trim().parse::<f32>().unwrap_or(default)
}

/// Parses a plain number or the fallback argument of an expression such as
/// `JOSM_pref("draw.area.extent_threshold", 0.5)`.
fn parse_number_expression(value: &str, default: f32) -> f32 {
    let value = value.trim();
    if let Ok(number) = value.parse::<f32>() {
        return number;
    }
    value
        .rsplit_once(',')
        .and_then(|(_, tail)| {
            tail.trim()
                .trim_end_matches(')')
                .trim()
                .parse::<f32>()
                .ok()
        })
        .unwrap_or(default)
}

fn parse_dashes(value: &str) -> Option<Vec<f32>> {
    let dashes: Vec<f32> = value
        .split([',', ' '])
        .filter(|part| !part.trim().is_empty())
        .filter_map(|part| part.trim().parse::<f32>().ok())
        .collect();
    (!dashes.is_empty()).then_some(dashes)
}

/// Parses `#rrggbb`, `name#rrggbb`, `rgb(...)`, `rgba(...)` and CSS names.
/// `none` and `default` mean "leave unpainted".
pub fn parse_color(value: &str) -> Option<Color32> {
    let value = value.trim().trim_matches('"').trim();
    if matches!(value, "none" | "default") {
        return None;
    }
    if let Some(hex) = value.strip_prefix('#') {
        return hex_color(hex);
    }
    if let Some((_, hex)) = value.rsplit_once('#') {
        return hex_color(hex);
    }
    let lower = value.to_ascii_lowercase();
    if let Some(inner) = lower
        .strip_prefix("rgba(")
        .and_then(|rest| rest.strip_suffix(')'))
    {
        let parts: Vec<&str> = inner.split(',').map(str::trim).collect();
        if parts.len() == 4 {
            let channel = |text: &str| text.parse::<f32>().ok();
            let (Some(r), Some(g), Some(b), Some(a)) = (
                channel(parts[0]),
                channel(parts[1]),
                channel(parts[2]),
                channel(parts[3]),
            ) else {
                return None;
            };
            let alpha = if a <= 1.0 { a * 255.0 } else { a };
            return Some(Color32::from_rgba_unmultiplied(
                r as u8,
                g as u8,
                b as u8,
                alpha as u8,
            ));
        }
        return None;
    }
    if let Some(inner) = lower
        .strip_prefix("rgb(")
        .and_then(|rest| rest.strip_suffix(')'))
    {
        let parts: Vec<&str> = inner.split(',').map(str::trim).collect();
        if parts.len() == 3 {
            let channel = |text: &str| text.parse::<u8>().ok();
            let (Some(r), Some(g), Some(b)) =
                (channel(parts[0]), channel(parts[1]), channel(parts[2]))
            else {
                return None;
            };
            return Some(Color32::from_rgb(r, g, b));
        }
        return None;
    }
    match lower.as_str() {
        "black" => Some(Color32::BLACK),
        "white" => Some(Color32::WHITE),
        "red" => Some(Color32::RED),
        "green" => Some(Color32::GREEN),
        "blue" => Some(Color32::BLUE),
        "yellow" => Some(Color32::YELLOW),
        "gray" | "grey" => Some(Color32::GRAY),
        "orange" => Some(Color32::from_rgb(255, 165, 0)),
        "purple" => Some(Color32::from_rgb(160, 32, 240)),
        "cyan" => Some(Color32::CYAN),
        "magenta" => Some(Color32::MAGENTA),
        _ => None,
    }
}

fn hex_color(hex: &str) -> Option<Color32> {
    let parse = |text: &str| u8::from_str_radix(text, 16).ok();
    match hex.len() {
        3 => {
            let r = parse(&hex[0..1])? * 17;
            let g = parse(&hex[1..2])? * 17;
            let b = parse(&hex[2..3])? * 17;
            Some(Color32::from_rgb(r, g, b))
        }
        6 => Some(Color32::from_rgb(
            parse(&hex[0..2])?,
            parse(&hex[2..4])?,
            parse(&hex[4..6])?,
        )),
        8 => Some(Color32::from_rgba_unmultiplied(
            parse(&hex[0..2])?,
            parse(&hex[2..4])?,
            parse(&hex[4..6])?,
            parse(&hex[6..8])?,
        )),
        _ => None,
    }
}

// ---------------------------------------------------------------------------------------
// Stylesheet catalog
// ---------------------------------------------------------------------------------------

/// Where a style came from, for persistence and reloading.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StyleSource {
    Builtin(&'static str),
    File(PathBuf),
}

/// One chooser entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StyleEntry {
    pub name: String,
    pub source: StyleSource,
}

impl StyleEntry {
    /// The stable id written to the settings file.
    pub fn id(&self) -> String {
        match &self.source {
            StyleSource::Builtin(name) => format!("builtin:{name}"),
            StyleSource::File(path) => format!("file:{}", path.display()),
        }
    }
}

fn default_sheet() -> Arc<StyleSheet> {
    static SHEET: OnceLock<Arc<StyleSheet>> = OnceLock::new();
    SHEET
        .get_or_init(|| Arc::new(StyleSheet::parse(DEFAULT_STYLE_TEXT)))
        .clone()
}

fn minimal_sheet() -> Arc<StyleSheet> {
    static SHEET: OnceLock<Arc<StyleSheet>> = OnceLock::new();
    SHEET
        .get_or_init(|| Arc::new(StyleSheet::parse(MINIMAL_STYLE_TEXT)))
        .clone()
}

#[derive(Debug, Default)]
struct StyleCache {
    revision: u64,
    /// The exact zoom, as `f64` bits. MapCSS style output is in screen units
    /// (widths, font sizes), so any zoom change invalidates it, not just a
    /// change of the rounded zoom level.
    zoom: u64,
    styles: HashMap<(u8, i64), Rc<Style>>,
}

/// One enabled paint style: its chooser entry, parsed sheet and effective
/// `setting::*` values. The stack is painted bottom-first.
#[derive(Clone, Debug)]
struct StyleLayer {
    entry: StyleEntry,
    sheet: Arc<StyleSheet>,
    setting_values: HashMap<String, bool>,
}

/// The active style stack plus the chooser catalog and the per-primitive
/// cache. More than one style can be enabled in the Map style dialog; each
/// layer's declarations are overlaid on the ones below it.
pub struct MapStyle {
    /// The topmost style's name, shown in menus and the status bar.
    pub name: String,
    /// The topmost style's stable id, used for settings and persistence.
    pub source_id: String,
    /// Enabled styles in paint order, bottom first.
    layers: Vec<StyleLayer>,
    pub entries: Vec<StyleEntry>,
    /// User overrides of the style's `setting::*` declarations, per style id.
    setting_overrides: HashMap<String, HashMap<String, bool>>,
    /// The effective values for the topmost style (defaults plus overrides).
    setting_values: HashMap<String, bool>,
    cache: RefCell<StyleCache>,
}

impl Clone for MapStyle {
    fn clone(&self) -> Self {
        Self {
            name: self.name.clone(),
            source_id: self.source_id.clone(),
            layers: self.layers.clone(),
            entries: self.entries.clone(),
            setting_overrides: self.setting_overrides.clone(),
            setting_values: self.setting_values.clone(),
            cache: RefCell::new(StyleCache::default()),
        }
    }
}

impl std::fmt::Debug for MapStyle {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("MapStyle")
            .field("name", &self.name)
            .field("source_id", &self.source_id)
            .finish_non_exhaustive()
    }
}

impl Default for MapStyle {
    fn default() -> Self {
        let entries = vec![
            StyleEntry {
                name: "JOSM default".to_owned(),
                source: StyleSource::Builtin("JOSM default"),
            },
            StyleEntry {
                name: "Minimal".to_owned(),
                source: StyleSource::Builtin("Minimal"),
            },
        ];
        let sheet = default_sheet();
        let setting_values = sheet.default_setting_values();
        Self {
            name: entries[0].name.clone(),
            source_id: entries[0].id(),
            setting_values,
            layers: vec![StyleLayer {
                entry: entries[0].clone(),
                sheet,
                setting_values: default_sheet().default_setting_values(),
            }],
            entries,
            setting_overrides: HashMap::new(),
            cache: RefCell::new(StyleCache {
                revision: u64::MAX,
                zoom: u64::MAX,
                styles: HashMap::new(),
            }),
        }
    }
}

impl MapStyle {
    /// A cheap fingerprint of everything that changes painted styles: the
    /// active style sources and the effective settings. Used by the map's pan
    /// shape cache to drop its shapes when the style changes.
    pub fn fingerprint(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        self.name.hash(&mut hasher);
        self.source_id.hash(&mut hasher);
        for layer in &self.layers {
            layer.entry.id().hash(&mut hasher);
        }
        let mut settings: Vec<(&String, &bool)> = self.setting_values.iter().collect();
        settings.sort();
        for (name, value) in settings {
            name.hash(&mut hasher);
            value.hash(&mut hasher);
        }
        hasher.finish()
    }

    /// Selects a style by its stable id (`builtin:…` or `file:…`) and makes it
    /// the only enabled style. A file style that no longer exists is reloaded
    /// and reported as an error.
    pub fn select(&mut self, id: &str) -> Result<(), String> {
        if let Some(entry) = self.entries.iter().find(|entry| entry.id() == id).cloned() {
            return self.activate(entry);
        }
        if let Some(path) = id.strip_prefix("file:") {
            return self.load_file(Path::new(path));
        }
        Err(format!("Unknown map style {id}"))
    }

    fn activate(&mut self, entry: StyleEntry) -> Result<(), String> {
        let layer = self.make_layer(entry)?;
        self.layers = vec![layer];
        self.refresh_top();
        Ok(())
    }

    fn sheet_for(&self, entry: &StyleEntry) -> Result<Arc<StyleSheet>, String> {
        match &entry.source {
            StyleSource::Builtin("Minimal") => Ok(minimal_sheet()),
            StyleSource::Builtin(_) => Ok(default_sheet()),
            StyleSource::File(path) => Ok(Arc::new(StyleSheet::parse(&read_with_imports(path)?))),
        }
    }

    fn make_layer(&self, entry: StyleEntry) -> Result<StyleLayer, String> {
        let sheet = self.sheet_for(&entry)?;
        let mut setting_values = sheet.default_setting_values();
        if let Some(overrides) = self.setting_overrides.get(&entry.id()) {
            for (name, value) in overrides {
                if sheet.setting(name).is_some() {
                    setting_values.insert(name.clone(), *value);
                }
            }
        }
        Ok(StyleLayer {
            entry,
            sheet,
            setting_values,
        })
    }

    /// Keeps the topmost layer's identity and settings in step after the
    /// stack changed, then drops the evaluated-style cache.
    fn refresh_top(&mut self) {
        if let Some(layer) = self.layers.last() {
            self.source_id = layer.entry.id();
            self.name = layer.entry.name.clone();
        }
        self.recompute_setting_values();
        *self.cache.borrow_mut() = StyleCache {
            revision: u64::MAX,
            ..StyleCache::default()
        };
    }

    /// The enabled style ids in paint order, bottom first.
    pub fn enabled_ids(&self) -> Vec<String> {
        self.layers.iter().map(|layer| layer.entry.id()).collect()
    }

    /// The enabled styles in paint order, bottom first.
    pub fn enabled_entries(&self) -> Vec<StyleEntry> {
        self.layers
            .iter()
            .map(|layer| layer.entry.clone())
            .collect()
    }

    pub fn is_enabled(&self, id: &str) -> bool {
        self.layers.iter().any(|layer| layer.entry.id() == id)
    }

    /// Enables or disables one style. At least one style stays enabled, like
    /// JOSM's MapPaint dialog.
    pub fn set_enabled(&mut self, id: &str, enabled: bool) -> Result<(), String> {
        let running = self.is_enabled(id);
        if enabled == running {
            return Ok(());
        }
        if enabled {
            let entry = self
                .entries
                .iter()
                .find(|entry| entry.id() == id)
                .cloned()
                .ok_or_else(|| format!("Unknown map style {id}"))?;
            let layer = self.make_layer(entry)?;
            self.layers.push(layer);
        } else {
            if self.layers.len() <= 1 {
                return Err("At least one map style must stay enabled".to_owned());
            }
            self.layers.retain(|layer| layer.entry.id() != id);
        }
        self.refresh_top();
        Ok(())
    }

    /// Restores an enabled-style stack from the configuration file. Unknown or
    /// missing files are skipped so a stale entry cannot break startup; an
    /// empty result keeps the current stack.
    pub fn restore_enabled(&mut self, ids: &[String]) {
        let mut layers = Vec::new();
        for id in ids {
            let Some(entry) = self.entries.iter().find(|entry| entry.id() == *id).cloned() else {
                eprintln!("warning: enabled map style {id} is no longer in the catalog");
                continue;
            };
            match self.make_layer(entry) {
                Ok(layer) => layers.push(layer),
                Err(error) => eprintln!("warning: could not restore map style {id}: {error}"),
            }
        }
        if layers.is_empty() {
            return;
        }
        self.layers = layers;
        self.refresh_top();
    }

    /// Moves an enabled style `delta` positions in the bottom-first paint
    /// order: positive paints it later (on top), negative earlier. Returns
    /// whether the order changed.
    pub fn move_style(&mut self, id: &str, delta: i32) -> bool {
        let Some(index) = self
            .layers
            .iter()
            .position(|layer| layer.entry.id() == id)
        else {
            return false;
        };
        let target = index as i32 + delta;
        if target < 0 || target as usize >= self.layers.len() {
            return false;
        }
        let layer = self.layers.remove(index);
        self.layers.insert(target as usize, layer);
        self.refresh_top();
        true
    }

    /// The deepest parent/child selector link depth across enabled styles.
    pub fn link_depth(&self) -> usize {
        self.layers
            .iter()
            .map(|layer| layer.sheet.link_depth())
            .max()
            .unwrap_or(0)
    }

    /// Whether any enabled style needs this primitive kind's parent links.
    pub fn needs_parent_links(&self, kind: PrimKind) -> bool {
        self.layers
            .iter()
            .any(|layer| layer.sheet.needs_parent_links(kind))
    }

    /// Whether any enabled style needs this primitive kind's child links.
    pub fn needs_child_links(&self, kind: PrimKind) -> bool {
        self.layers
            .iter()
            .any(|layer| layer.sheet.needs_child_links(kind))
    }

    /// The settings the topmost stylesheet declares.
    pub fn settings(&self) -> &[StyleSetting] {
        self.layers
            .last()
            .map(|layer| layer.sheet.settings.as_slice())
            .unwrap_or(&[])
    }

    fn top_sheet(&self) -> Option<&StyleSheet> {
        self.layers.last().map(|layer| layer.sheet.as_ref())
    }

    /// The effective value of one setting (default plus any user override).
    pub fn setting_value(&self, name: &str) -> Option<bool> {
        self.setting_values.get(name).copied()
    }

    /// Changes one setting for the topmost style. Changing a setting back to
    /// its default removes the stored override.
    pub fn set_setting(&mut self, name: &str, value: bool) {
        let Some(setting) = self.top_sheet().and_then(|sheet| sheet.setting(name)) else {
            return;
        };
        let default = setting.default;
        let overrides = self
            .setting_overrides
            .entry(self.source_id.clone())
            .or_default();
        if value == default {
            overrides.remove(name);
        } else {
            overrides.insert(name.to_owned(), value);
        }
        if overrides.is_empty() {
            self.setting_overrides.remove(&self.source_id);
        }
        self.setting_values.insert(name.to_owned(), value);
        if let Some(layer) = self.layers.last_mut() {
            layer.setting_values.insert(name.to_owned(), value);
        }
        self.cache.borrow_mut().styles.clear();
    }

    /// Restores every setting of the topmost style to its declared default.
    pub fn reset_settings(&mut self) {
        self.setting_overrides.remove(&self.source_id);
        self.recompute_setting_values();
        self.cache.borrow_mut().styles.clear();
    }

    /// Replaces the persisted overrides (loaded from the settings file).
    pub fn restore_settings(&mut self, saved: &HashMap<String, HashMap<String, bool>>) {
        self.setting_overrides = saved.clone();
        self.recompute_setting_values();
        self.cache.borrow_mut().styles.clear();
    }

    /// The overrides to write to the settings file, one map per style id.
    pub fn setting_overrides(&self) -> &HashMap<String, HashMap<String, bool>> {
        &self.setting_overrides
    }

    fn recompute_setting_values(&mut self) {
        for layer in &mut self.layers {
            let mut values = layer.sheet.default_setting_values();
            if let Some(overrides) = self.setting_overrides.get(&layer.entry.id()) {
                for (name, value) in overrides {
                    if layer.sheet.setting(name).is_some() {
                        values.insert(name.clone(), *value);
                    }
                }
            }
            layer.setting_values = values;
        }
        self.setting_values = self
            .layers
            .last()
            .map(|layer| layer.setting_values.clone())
            .unwrap_or_default();
    }

    /// Loads a `.mapcss` file, adds it to the chooser and activates it.
    pub fn load_file(&mut self, path: &Path) -> Result<(), String> {
        let path = path
            .canonicalize()
            .unwrap_or_else(|_| path.to_path_buf());
        let _text = read_with_imports(&path)?;
        let name = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or("style")
            .to_owned();
        let entry = StyleEntry {
            name,
            source: StyleSource::File(path),
        };
        if !self.entries.contains(&entry) {
            self.entries.push(entry.clone());
        }
        self.activate(entry)
    }

    /// Adds a discovered style file without making it active.
    pub fn add_file_entry(&mut self, path: PathBuf) {
        let entry = StyleEntry {
            name: path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .unwrap_or("style")
                .to_owned(),
            source: StyleSource::File(path),
        };
        if !self.entries.contains(&entry) {
            self.entries.push(entry);
        }
    }

    /// A cached style for this primitive at the current revision and zoom
    /// level, if one was already evaluated. Callers use it to skip building
    /// parent/child link summaries on a warm frame.
    pub fn cached_style(
        &self,
        prim: PrimKind,
        id: i64,
        zoom: f64,
        revision: u64,
    ) -> Option<Rc<Style>> {
        let zoom_key = zoom.to_bits();
        let cache = self.cache.borrow();
        if revision != cache.revision || zoom_key != cache.zoom {
            return None;
        }
        cache.styles.get(&(prim as u8, id)).cloned()
    }

    /// Evaluates and caches the style for one primitive at the current
    /// revision and zoom level.
    pub fn style_for(
        &self,
        prim: PrimKind,
        id: i64,
        tags: &Tags,
        geometry: Geometry,
        zoom: f64,
        revision: u64,
        links: Links<'_>,
    ) -> Rc<Style> {
        let zoom_key = zoom.to_bits();
        let mut cache = self.cache.borrow_mut();
        if revision != cache.revision || zoom_key != cache.zoom {
            cache.styles.clear();
            cache.revision = revision;
            cache.zoom = zoom_key;
        }
        let key = (prim as u8, id);
        cache
            .styles
            .entry(key)
            .or_insert_with(|| {
                let mut merged: Option<Style> = None;
                for layer in &self.layers {
                    let style = layer.sheet.evaluate_with_links_and_settings(
                        prim,
                        tags,
                        geometry,
                        zoom,
                        links,
                        &layer.setting_values,
                    );
                    match &mut merged {
                        Some(base) => base.overlay(&style),
                        None => merged = Some(style),
                    }
                }
                Rc::new(merged.unwrap_or_default())
            })
            .clone()
    }
}

/// Reads a stylesheet and expands `@import "file";` / `@import url("file");`
/// relative to it. Cycles are not followed twice.
pub fn read_with_imports(path: &Path) -> Result<String, String> {
    let mut seen = HashSet::new();
    read_with_imports_inner(path, &mut seen)
}

fn read_with_imports_inner(path: &Path, seen: &mut HashSet<PathBuf>) -> Result<String, String> {
    let path = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    if !seen.insert(path.clone()) {
        return Ok(String::new());
    }
    let text = std::fs::read_to_string(&path)
        .map_err(|error| format!("Could not read {}: {error}", path.display()))?;
    let base = path.parent().unwrap_or_else(|| Path::new("."));
    let mut out = String::with_capacity(text.len());
    for line in text.lines() {
        let trimmed = line.trim();
        if let Some(import) = trimmed.strip_prefix("@import") {
            let import = import.trim().trim_end_matches(';').trim();
            let import = import
                .strip_prefix("url(")
                .and_then(|rest| rest.strip_suffix(')'))
                .unwrap_or(import)
                .trim()
                .trim_matches(['"', '\'']);
            if !import.is_empty() {
                let imported = base.join(import);
                out.push_str(&read_with_imports_inner(&imported, seen)?);
                out.push('\n');
            }
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    Ok(out)
}

/// Style files next to the user's configuration, so a desktop install can add
/// styles without rebuilding.
pub fn discover_styles() -> Vec<PathBuf> {
    let Some(dir) = styles_dir() else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|extension| extension == "mapcss"))
        .collect();
    paths.sort();
    paths
}

fn styles_dir() -> Option<PathBuf> {
    if let Ok(path) = std::env::var("ROSM_STYLES_DIR") {
        if !path.trim().is_empty() {
            return Some(PathBuf::from(path));
        }
    }
    let base = std::env::var("XDG_CONFIG_HOME")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var("HOME")
                .ok()
                .filter(|value| !value.trim().is_empty())
                .map(|home| PathBuf::from(home).join(".config"))
        })?;
    Some(base.join("rosm").join("styles"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tags(pairs: &[(&str, &str)]) -> Tags {
        let mut tags = Tags::new();
        for (key, value) in pairs {
            tags.put(*key, *value);
        }
        tags
    }

    #[test]
    fn parses_zoom_ranges() {
        let sheet = StyleSheet::parse(
            r#"
            way|z-15 { color: #ff0000; width: 1; }
            way|z16-17 { color: #00ff00; width: 2; }
            way|z18- { color: #0000ff; width: 3; }
            "#,
        );
        let tags = tags(&[("highway", "residential")]);
        let geometry = Geometry::default();
        assert_eq!(
            sheet.evaluate(PrimKind::Way, &tags, geometry, 12.0).line_color,
            Some(Color32::RED)
        );
        assert_eq!(
            sheet.evaluate(PrimKind::Way, &tags, geometry, 16.4).line_color,
            Some(Color32::GREEN)
        );
        assert_eq!(
            sheet.evaluate(PrimKind::Way, &tags, geometry, 19.0).line_color,
            Some(Color32::BLUE)
        );
    }

    #[test]
    fn evaluates_tag_selectors_and_paint_properties() {
        let sheet = StyleSheet::parse(
            r#"
            way[highway=primary] {
                width: 4;
                color: primary#fb805f;
                dashes: 6, 3;
                casing-width: 1.5;
                casing-color: black;
                text: auto;
                text-color: white;
            }
            way[highway=primary][name="Main Street"] { width: +2; }
            "#,
        );
        let tags = tags(&[("highway", "primary"), ("name", "Main Street")]);
        let style = sheet.evaluate(PrimKind::Way, &tags, Geometry::default(), 18.0);
        assert_eq!(style.line_color, Some(Color32::from_rgb(0xfb, 0x80, 0x5f)));
        assert_eq!(style.line_width, 6.0, "a later +2 declaration is additive");
        assert_eq!(style.line_dashes, Some(vec![6.0, 3.0]));
        assert_eq!(style.casing_width, 1.5);
        assert_eq!(style.casing_color, Some(Color32::BLACK));
        assert_eq!(style.label(&tags).as_deref(), Some("Main Street"));
    }

    #[test]
    fn areas_only_match_closed_area_styled_ways() {
        let sheet = StyleSheet::parse(
            r#"
            area[building] { fill-color: #aa8866; }
            way[building] { color: #ffffff; width: 1; }
            "#,
        );
        let tags = tags(&[("building", "yes")]);
        let closed = Geometry::for_tags(&tags, true);
        let open = Geometry::for_tags(&tags, false);
        let area = sheet.evaluate(PrimKind::Way, &tags, closed, 17.0);
        assert_eq!(area.fill_color, Some(Color32::from_rgb(0xaa, 0x88, 0x66)));
        assert_eq!(area.line_color, Some(Color32::WHITE));
        let line = sheet.evaluate(PrimKind::Way, &tags, open, 17.0);
        assert_eq!(line.fill_color, None);
        assert_eq!(line.line_color, Some(Color32::WHITE));
    }

    #[test]
    fn area_selectors_match_multipolygon_relations() {
        let sheet = StyleSheet::parse("area[natural=water] { fill-color: #0000ff; }");
        let tags = tags(&[("type", "multipolygon"), ("natural", "water")]);
        let geometry = Geometry {
            closed: true,
            area_style: true,
            selected: false,
            connection: false,
        };
        let relation = sheet.evaluate(PrimKind::Relation, &tags, geometry, 17.0);
        assert_eq!(relation.fill_color, Some(Color32::BLUE));
        let not_an_area = sheet.evaluate(
            PrimKind::Relation,
            &tags,
            Geometry {
                closed: true,
                area_style: false,
                selected: false,
                connection: false,
            },
            17.0,
        );
        assert_eq!(not_an_area.fill_color, None);
    }

    #[test]
    fn repeat_image_and_partial_fill_properties_parse() {
        let sheet = StyleSheet::parse(
            r#"
            way[barrier=city_wall] {
                repeat-image: "presets/barrier/barrier_pattern.svg";
                repeat-image-align: top;
                repeat-image-offset: 0.5;
            }
            area[setting("partial_fill")]:closed2 {
                fill-extent: 25;
                fill-extent-threshold: JOSM_pref("draw.area.extent_threshold", 0.5);
            }
            "#,
        );
        let wall = tags(&[("barrier", "city_wall")]);
        let style = sheet.evaluate(PrimKind::Way, &wall, Geometry::default(), 17.0);
        assert_eq!(
            style.repeat_image.as_deref(),
            Some("presets/barrier/barrier_pattern.svg")
        );
        assert_eq!(style.repeat_image_align, RepeatAlign::Top);
        assert!((style.repeat_image_offset - 0.5).abs() < 1e-6);

        let park = tags(&[("leisure", "park")]);
        let area = sheet.evaluate(
            PrimKind::Way,
            &park,
            Geometry::for_tags(&park, true),
            17.0,
        );
        assert!((area.fill_extent - 25.0).abs() < 1e-6);
        assert!((area.fill_extent_threshold - 0.5).abs() < 1e-6);
    }

    #[test]
    fn child_and_parent_paint_selectors_use_neighbour_tags() {
        let sheet = StyleSheet::parse(
            r#"
            node[amenity=bench] { symbol-size: 5; }
            way > node { symbol-size: 2; }
            relation[type=enforcement] >[role="device"] node { icon-image: "x.svg"; }
            node < way { width: 7; }
            "#,
        );
        let node_tags = tags(&[("amenity", "bench")]);
        let way_tags = tags(&[("highway", "footway")]);
        let parents = [LinkNeighbor {
            kind: PrimKind::Way,
            tags: &way_tags,
            role: "",
            index: 0,
            count: 2,
            parents: Vec::new(),
            children: Vec::new(),
        }];
        let style = sheet.evaluate_with_links(
            PrimKind::Node,
            &node_tags,
            Geometry::default(),
            17.0,
            Links {
                parents: &parents,
                children: &[],
            },
        );
        assert_eq!(style.symbol_size, 2.0);
        let alone = sheet.evaluate(PrimKind::Node, &node_tags, Geometry::default(), 17.0);
        assert_eq!(alone.symbol_size, 5.0);

        let relation_tags = tags(&[("type", "enforcement")]);
        let parents = [LinkNeighbor {
            kind: PrimKind::Relation,
            tags: &relation_tags,
            role: "device",
            index: 1,
            count: 3,
            parents: Vec::new(),
            children: Vec::new(),
        }];
        let style = sheet.evaluate_with_links(
            PrimKind::Node,
            &node_tags,
            Geometry::default(),
            17.0,
            Links {
                parents: &parents,
                children: &[],
            },
        );
        assert_eq!(style.icon.as_deref(), Some("x.svg"));

        // `node < way`: the way is the primitive and its child node matches.
        let children = [LinkNeighbor {
            kind: PrimKind::Node,
            tags: &node_tags,
            role: "",
            index: 1,
            count: 2,
            parents: Vec::new(),
            children: Vec::new(),
        }];
        let style = sheet.evaluate_with_links(
            PrimKind::Way,
            &way_tags,
            Geometry::default(),
            17.0,
            Links {
                parents: &[],
                children: &children,
            },
        );
        assert_eq!(style.line_width, 7.0);
    }

    #[test]
    fn link_needs_are_recorded_per_primitive_kind() {
        let sheet = StyleSheet::parse(
            r#"
            way > node { symbol-size: 2; }
            relation[type=enforcement] > node { symbol-size: 3; }
            node < way { width: 4; }
            "#,
        );
        assert!(sheet.needs_parent_links(PrimKind::Node));
        assert!(!sheet.needs_parent_links(PrimKind::Way));
        assert!(!sheet.needs_child_links(PrimKind::Node));
        assert!(sheet.needs_child_links(PrimKind::Way));
        let plain = StyleSheet::parse("node { symbol-size: 2; }");
        assert!(!plain.needs_parent_links(PrimKind::Node));
    }

    #[test]
    fn nested_link_selectors_walk_two_levels() {
        let sheet = StyleSheet::parse(
            r#"
            node[amenity=bench] { symbol-size: 5; }
            relation[boundary=protected_area] > way > node { symbol-size: 3; }
            "#,
        );
        assert_eq!(sheet.link_depth(), 2);
        let node_tags = tags(&[("amenity", "bench")]);
        let way_tags = tags(&[("barrier", "fence")]);
        let relation_tags = tags(&[("boundary", "protected_area")]);
        let parents = [LinkNeighbor {
            kind: PrimKind::Way,
            tags: &way_tags,
            role: "outer",
            index: 0,
            count: 1,
            parents: vec![LinkNeighbor {
                kind: PrimKind::Relation,
                tags: &relation_tags,
                role: "",
                index: 0,
                count: 1,
                parents: Vec::new(),
                children: Vec::new(),
            }],
            children: Vec::new(),
        }];
        let style = sheet.evaluate_with_links(
            PrimKind::Node,
            &node_tags,
            Geometry::default(),
            17.0,
            Links {
                parents: &parents,
                children: &[],
            },
        );
        assert_eq!(style.symbol_size, 3.0);
        let without_relation = [LinkNeighbor {
            kind: PrimKind::Way,
            tags: &way_tags,
            role: "outer",
            index: 0,
            count: 1,
            parents: Vec::new(),
            children: Vec::new(),
        }];
        let style = sheet.evaluate_with_links(
            PrimKind::Node,
            &node_tags,
            Geometry::default(),
            17.0,
            Links {
                parents: &without_relation,
                children: &[],
            },
        );
        assert_eq!(style.symbol_size, 5.0);
    }

    #[test]
    fn setting_is_prop_set_and_prop_work() {
        let sheet = StyleSheet::parse(
            r#"
            setting::hide_icons { type: boolean; default: true; }
            setting::alt { type: boolean; default: false; }
            node { icon-image: "x.png"; }
            node[setting("hide_icons")][!is_prop_set(icon-image)] { symbol-size: 2; }
            node[!setting("hide_icons")] { symbol-size: 7; }
            node[setting("alt")] { symbol-size: 9; }
            node[is_prop_set(icon-image)] { symbol-size: 4; }
            node[prop(marker, default) = set] { symbol-size: 5; }
            "#,
        );
        let style = sheet.evaluate(PrimKind::Node, &tags(&[]), Geometry::default(), 17.0);
        assert_eq!(style.symbol_size, 4.0);
        assert_eq!(style.icon.as_deref(), Some("x.png"));
        assert!(style.props.contains_key("icon-image"));
        assert_eq!(sheet.setting("hide_icons").map(|s| s.default), Some(true));
        assert_eq!(sheet.setting("alt").map(|s| s.default), Some(false));
    }

    #[test]
    fn style_settings_expose_their_labels_and_defaults() {
        let sheet = StyleSheet::parse(
            r#"
            setting::hide_icons {
                type: boolean;
                label: tr("Hide icons at low zoom");
                default: true;
            }
            setting::alt { type: boolean; default: false; }
            "#,
        );
        assert_eq!(sheet.settings.len(), 2);
        let hide = sheet.setting("hide_icons").unwrap();
        assert_eq!(hide.label, "Hide icons at low zoom");
        assert!(hide.default);
        let alt = sheet.setting("alt").unwrap();
        assert_eq!(alt.label, "alt", "a missing label falls back to the name");
        assert!(!alt.default);
    }

    #[test]
    fn map_style_overrides_feed_setting_in_selectors() {
        let mut style = MapStyle::default();
        let tags = tags(&[("highway", "residential"), ("name", "Main Street")]);
        let geometry = Geometry::default();
        let with_labels = style.style_for(
            PrimKind::Way,
            1,
            &tags,
            geometry,
            19.0,
            1,
            Links::default(),
        );
        assert_eq!(with_labels.label(&tags).as_deref(), Some("Main Street"));

        assert_eq!(style.setting_value("highway_labels"), Some(true));
        style.set_setting("highway_labels", false);
        assert_eq!(style.setting_value("highway_labels"), Some(false));
        let without_labels = style.style_for(
            PrimKind::Way,
            1,
            &tags,
            geometry,
            19.0,
            1,
            Links::default(),
        );
        assert_eq!(without_labels.label(&tags), None);

        style.reset_settings();
        assert_eq!(style.setting_value("highway_labels"), Some(true));
        let reset = style.style_for(
            PrimKind::Way,
            1,
            &tags,
            geometry,
            19.0,
            1,
            Links::default(),
        );
        assert_eq!(reset.label(&tags).as_deref(), Some("Main Street"));
    }

    #[test]
    fn a_style_cache_filled_at_one_zoom_is_not_reused_at_another() {
        let style = MapStyle::default();
        let tags = tags(&[("highway", "residential"), ("name", "Main Street")]);
        let geometry = Geometry::default();
        let _ = style.style_for(
            PrimKind::Way,
            1,
            &tags,
            geometry,
            12.4,
            1,
            Links::default(),
        );
        assert!(style.cached_style(PrimKind::Way, 1, 12.4, 1).is_some());
        assert!(
            style.cached_style(PrimKind::Way, 1, 12.6, 1).is_none(),
            "a fractional zoom change must invalidate screen-space style output"
        );
        // Reusing the cache after the zoom change must equal a fresh evaluation.
        let reused = style.style_for(
            PrimKind::Way,
            1,
            &tags,
            geometry,
            12.6,
            1,
            Links::default(),
        );
        let fresh = MapStyle::default().style_for(
            PrimKind::Way,
            1,
            &tags,
            geometry,
            12.6,
            1,
            Links::default(),
        );
        assert_eq!(format!("{reused:?}"), format!("{fresh:?}"));
    }

    #[test]
    fn parses_colors_dashes_and_widths() {
        assert_eq!(parse_color("#ff0000"), Some(Color32::RED));
        assert_eq!(parse_color("road#00ff00"), Some(Color32::GREEN));
        assert_eq!(parse_color("rgb(1,2,3)"), Some(Color32::from_rgb(1, 2, 3)));
        assert_eq!(parse_color("none"), None);
        assert_eq!(parse_dashes("9, 3 1"), Some(vec![9.0, 3.0, 1.0]));
        assert_eq!(set_width("+2", 3.0), 5.0);
        assert_eq!(set_width("2", 3.0), 2.0);
    }

    #[test]
    fn the_embedded_default_style_parses_and_paints_a_road() {
        let sheet = StyleSheet::parse(DEFAULT_STYLE_TEXT);
        assert!(!sheet.rules.is_empty());
        let tags = tags(&[("highway", "motorway"), ("name", "A 1")]);
        let style = sheet.evaluate(PrimKind::Way, &tags, Geometry::default(), 17.0);
        assert_eq!(style.line_width, 3.0);
        assert_eq!(style.line_color, Some(Color32::from_rgb(0x80, 0x9b, 0xc0)));
        assert_eq!(
            sheet.setting("highway_labels").map(|setting| setting.default),
            Some(true)
        );
    }

    #[test]
    fn minimal_style_has_fill_casing_and_labels() {
        let sheet = StyleSheet::parse(MINIMAL_STYLE_TEXT);
        let road = tags(&[("highway", "motorway"), ("name", "A 1")]);
        let style = sheet.evaluate(PrimKind::Way, &road, Geometry::default(), 18.0);
        assert_eq!(style.line_width, 4.0);
        assert_eq!(style.casing_width, 1.0);
        assert_eq!(style.label(&road).as_deref(), Some("A 1"));
        let building = tags(&[("building", "yes")]);
        let area = sheet.evaluate(
            PrimKind::Way,
            &building,
            Geometry::for_tags(&building, true),
            17.0,
        );
        assert!(area.fill_color.is_some());
    }

    #[test]
    fn imports_are_expanded_relative_to_the_file() {
        let dir = std::env::temp_dir().join(format!("rosm-mapcss-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("base.mapcss"),
            "way[highway] { color: #ff0000; width: 2; }\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("main.mapcss"),
            "@import \"base.mapcss\";\nway[building] { fill-color: #00ff00; }\n",
        )
        .unwrap();
        let text = read_with_imports(&dir.join("main.mapcss")).unwrap();
        let sheet = StyleSheet::parse(&text);
        let road = sheet.evaluate(
            PrimKind::Way,
            &tags(&[("highway", "residential")]),
            Geometry::default(),
            17.0,
        );
        assert_eq!(road.line_color, Some(Color32::RED));
        let building = tags(&[("building", "yes")]);
        let area = sheet.evaluate(
            PrimKind::Way,
            &building,
            Geometry::for_tags(&building, true),
            17.0,
        );
        assert_eq!(area.fill_color, Some(Color32::GREEN));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_custom_file_style_joins_the_catalog_and_can_be_selected_again() {
        let dir = std::env::temp_dir().join(format!("rosm-style-catalog-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("contrast.mapcss");
        std::fs::write(&path, "way[highway] { color: #123456; width: 5; }\n").unwrap();

        let mut map_style = MapStyle::default();
        assert_eq!(map_style.entries.len(), 2);
        map_style.load_file(&path).unwrap();
        assert_eq!(map_style.entries.len(), 3);
        assert_eq!(map_style.name, "contrast");

        let id = map_style.source_id.clone();
        map_style.select("builtin:JOSM default").unwrap();
        assert_eq!(map_style.name, "JOSM default");
        map_style.select(&id).unwrap();
        assert_eq!(map_style.name, "contrast");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn styles_can_be_enabled_disabled_and_reordered() {
        let mut style = MapStyle::default();
        assert_eq!(style.enabled_ids(), vec!["builtin:JOSM default"]);
        assert!(!style.is_enabled("builtin:Minimal"));
        style.set_enabled("builtin:Minimal", true).unwrap();
        assert_eq!(
            style.enabled_ids(),
            vec!["builtin:JOSM default", "builtin:Minimal"]
        );
        assert_eq!(style.source_id, "builtin:Minimal");
        assert!(style.move_style("builtin:JOSM default", 1));
        assert_eq!(
            style.enabled_ids(),
            vec!["builtin:Minimal", "builtin:JOSM default"]
        );
        assert_eq!(style.source_id, "builtin:JOSM default");
        assert!(!style.move_style("builtin:JOSM default", 1));
        style.set_enabled("builtin:Minimal", false).unwrap();
        assert_eq!(style.enabled_ids(), vec!["builtin:JOSM default"]);
        let error = style
            .set_enabled("builtin:JOSM default", false)
            .unwrap_err();
        assert!(error.contains("At least one"), "{error}");
        assert!(style.set_enabled("no such style", true).is_err());
    }

    #[test]
    fn an_upper_style_overlays_only_its_own_declarations() {
        let mut base = Style::default();
        base.line_color = Some(Color32::RED);
        base.line_width = 2.0;
        base.fill_color = Some(Color32::BLUE);
        let mut top = Style::default();
        top.line_width = 5.0;
        top.fill_color = Some(Color32::GREEN);
        top.symbol_size = 4.0;
        base.overlay(&top);
        assert_eq!(base.line_color, Some(Color32::RED), "lower colour stays");
        assert_eq!(base.line_width, 5.0);
        assert_eq!(base.fill_color, Some(Color32::GREEN));
        assert_eq!(base.symbol_size, 4.0);
    }

    #[test]
    fn a_selected_area_keeps_its_fill_colour() {
        let mut base = Style::default();
        base.fill_color = Some(Color32::from_rgb(0x6b, 0x5b, 0x4b));
        base.fill_opacity = 0.75;
        base.line_color = Some(Color32::from_rgb(0xc9, 0xb7, 0x9c));
        base.line_width = 1.0;
        base.text_color = Some(Color32::WHITE);

        let selected = base.selected(Color32::from_rgb(255, 150, 64));

        // Selection only adds an accent outline: the fill and everything else
        // the MapCSS style set survive the merge.
        assert_eq!(selected.fill_color, base.fill_color);
        assert_eq!(selected.fill_opacity, base.fill_opacity);
        assert_eq!(selected.text_color, base.text_color);
        assert_eq!(selected.line_color, Some(Color32::from_rgb(255, 150, 64)));
        assert!(selected.line_width > base.line_width, "the mark is thicker");

        // Even a style that only fills (no line of its own) keeps its fill.
        let fill_only = Style {
            fill_color: Some(Color32::BLUE),
            ..Style::default()
        };
        let selected = fill_only.selected(Color32::RED);
        assert_eq!(selected.fill_color, Some(Color32::BLUE));
        assert_eq!(selected.line_width, 3.0);
    }

    #[test]
    fn the_enabled_stack_drives_the_merged_paint_style() {
        let dir = std::env::temp_dir().join(format!("rosm-style-stack-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let base = dir.join("base.mapcss");
        let top = dir.join("top.mapcss");
        std::fs::write(&base, "way[highway] { color: #102030; width: 2; }\n").unwrap();
        std::fs::write(&top, "way[highway] { width: 6; }\n").unwrap();
        let mut style = MapStyle::default();
        style.load_file(&base).unwrap();
        style.load_file(&top).unwrap();
        let base_id = format!("file:{}", base.canonicalize().unwrap().display());
        let top_id = format!("file:{}", top.canonicalize().unwrap().display());
        style.select(&base_id).unwrap();
        style.set_enabled(&top_id, true).unwrap();
        let way_tags = tags(&[("highway", "residential")]);
        let merged = style.style_for(
            PrimKind::Way,
            1,
            &way_tags,
            Geometry::default(),
            17.0,
            1,
            Links::default(),
        );
        assert_eq!(merged.line_width, 6.0);
        assert_eq!(merged.line_color, Some(Color32::from_rgb(0x10, 0x20, 0x30)));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn only_uninteresting_tags_do_not_count_as_tagged() {
        let sheet = StyleSheet::parse("node:tagged { symbol-size: 5; }");
        let style = sheet.evaluate(PrimKind::Node, &tags(&[("source", "survey")]), Geometry::default(), 17.0);
        assert_eq!(style.symbol_size, 0.0);
        let style = sheet.evaluate(PrimKind::Node, &tags(&[("amenity", "bench")]), Geometry::default(), 17.0);
        assert_eq!(style.symbol_size, 5.0);
    }

    #[test]
    fn connection_nodes_match_the_connection_pseudo_class() {
        let sheet = StyleSheet::parse("node:connection { symbol-size: 7; symbol-stroke-color: #ffff00; }");
        let node = tags(&[]);
        let alone = sheet.evaluate(PrimKind::Node, &node, Geometry::default(), 19.0);
        assert_eq!(alone.symbol_size, 0.0);
        let shared = sheet.evaluate(
            PrimKind::Node,
            &node,
            Geometry {
                connection: true,
                ..Geometry::default()
            },
            19.0,
        );
        assert_eq!(shared.symbol_size, 7.0);
        assert_eq!(shared.symbol_stroke, Some(Color32::from_rgb(255, 255, 0)));
    }
}
