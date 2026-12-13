//! The Filter dialog's model, JOSM's `gui/dialogs/FilterDialog` and the
//! `data/osm/Filter` list.
//!
//! Each enabled filter is a JOSM search expression with a mode: **hide** the
//! matching primitives or **disable** them (they stay visible in grey and are
//! not selectable). An inverted filter keeps the matching primitives and
//! filters everything else, JOSM's "show only" mode.
//!
//! Like JOSM, a hidden way hides its untagged nodes, and an inverted filter
//! keeps the nodes of a visible way so the way can still be edited. Disabled
//! and hidden primitives are removed from the selection.
//!
//! The matching is pure data, so the whole model is unit-tested without a
//! window.

use std::collections::HashSet;
use std::hash::{DefaultHasher, Hash, Hasher};

use crate::osm::{DataSet, PrimitiveRef};
use rosm_core::search::SearchQuery;

/// What goes with a matching primitive.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FilterMode {
    /// Remove it from the map entirely.
    #[default]
    Hide,
    /// Draw it in grey and make it unpickable.
    Disable,
}

impl FilterMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Hide => "Hide",
            Self::Disable => "Disable",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::Hide => "hide",
            Self::Disable => "disable",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        match key.trim().to_lowercase().as_str() {
            "hide" | "hidden" => Some(Self::Hide),
            "disable" | "disabled" => Some(Self::Disable),
            _ => None,
        }
    }
}

/// The JOSM multikey actions on the filter table: Alt+Ctrl+E toggles a
/// filter's enabled switch, Alt+Ctrl+H toggles its hide/disable mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FilterAction {
    Enable,
    Hide,
}

impl FilterAction {
    pub fn label(self) -> &'static str {
        match self {
            Self::Enable => "Enable filter",
            Self::Hide => "Hiding filter",
        }
    }
}

/// The number key JOSM shows for a filter row: `1`…`9`, `0`, then `A`…`Z`.
pub fn multikey_label(index: usize) -> Option<char> {
    const DIGITS: [char; 10] = ['1', '2', '3', '4', '5', '6', '7', '8', '9', '0'];
    if index < DIGITS.len() {
        Some(DIGITS[index])
    } else if index < DIGITS.len() + 26 {
        Some((b'A' + (index - DIGITS.len()) as u8) as char)
    } else {
        None
    }
}

/// One filter row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FilterEntry {
    pub enabled: bool,
    pub expression: String,
    pub mode: FilterMode,
    /// JOSM's "Inverse filter": matching primitives stay, everything else is
    /// filtered.
    pub inverted: bool,
}

impl FilterEntry {
    pub fn new(expression: impl Into<String>, mode: FilterMode) -> Self {
        Self {
            enabled: true,
            expression: expression.into(),
            mode,
            inverted: false,
        }
    }

    /// The persisted one-line form: `enabled|mode|inverted|expression`.
    pub fn encode(&self) -> String {
        format!(
            "{}|{}|{}|{}",
            if self.enabled { 1 } else { 0 },
            self.mode.key(),
            if self.inverted { 1 } else { 0 },
            self.expression
        )
    }

    pub fn decode(text: &str) -> Option<Self> {
        let mut parts = text.splitn(4, '|');
        let enabled = parts.next()? != "0";
        let mode = FilterMode::from_key(parts.next()?)?;
        let inverted = parts.next()? != "0";
        let expression = parts.next()?.trim();
        if expression.is_empty() {
            return None;
        }
        Some(Self {
            enabled,
            expression: expression.to_owned(),
            mode,
            inverted,
        })
    }
}

/// The primitives a filter set removes or greys out.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FilterMarks {
    pub hidden: HashSet<PrimitiveRef>,
    pub disabled: HashSet<PrimitiveRef>,
}

impl FilterMarks {
    pub fn hidden_count(&self) -> usize {
        self.hidden.len()
    }

    pub fn disabled_count(&self) -> usize {
        self.disabled.len()
    }

    pub fn is_empty(&self) -> bool {
        self.hidden.is_empty() && self.disabled.is_empty()
    }
}

/// The dialog state and the cached filter result.
#[derive(Clone, Debug, Default)]
pub struct FilterState {
    pub open: bool,
    pub entries: Vec<FilterEntry>,
    /// The row the edit buttons act on.
    pub selected: Option<usize>,
    /// The "add a filter" expression field.
    pub new_expression: String,
    pub new_mode: FilterMode,
    pub new_inverted: bool,
    pub error: Option<String>,
    /// The row toggled last by a multikey action, for the repeat shortcut.
    pub last_action: Option<(FilterAction, usize)>,
    marks: FilterMarks,
    signature: u64,
    revision: u64,
    /// Identity of the data set the marks were computed from: two layers can
    /// both sit at revision 0, so the revision alone is not a cache key.
    identity: usize,
    computed: bool,
}

impl FilterState {
    /// Every row as the settings file stores it.
    pub fn encoded(&self) -> Vec<String> {
        self.entries.iter().map(FilterEntry::encode).collect()
    }

    /// Replaces the rows from the settings file, dropping malformed entries.
    pub fn restore(&mut self, encoded: &[String]) {
        self.entries = encoded
            .iter()
            .filter_map(|line| FilterEntry::decode(line))
            .collect();
        self.selected = None;
        self.computed = false;
    }

    pub fn marks(&self) -> &FilterMarks {
        &self.marks
    }

    /// Adds a row after validating the expression.
    pub fn add(&mut self) -> Result<(), String> {
        let expression = self.new_expression.trim();
        if expression.is_empty() {
            return Err("Enter a search expression for the filter".to_owned());
        }
        SearchQuery::parse(expression)?;
        self.entries.push(FilterEntry {
            enabled: true,
            expression: expression.to_owned(),
            mode: self.new_mode,
            inverted: self.new_inverted,
        });
        self.new_expression.clear();
        self.selected = Some(self.entries.len() - 1);
        self.computed = false;
        Ok(())
    }

    pub fn remove(&mut self, index: usize) {
        if index < self.entries.len() {
            self.entries.remove(index);
            self.selected = self.selected.filter(|selected| *selected < self.entries.len());
            self.computed = false;
        }
    }

    pub fn move_up(&mut self, index: usize) {
        if index > 0 && index < self.entries.len() {
            self.entries.swap(index, index - 1);
            self.selected = Some(index - 1);
            self.computed = false;
        }
    }

    pub fn move_down(&mut self, index: usize) {
        if index + 1 < self.entries.len() {
            self.entries.swap(index, index + 1);
            self.selected = Some(index + 1);
            self.computed = false;
        }
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.selected = None;
        self.last_action = None;
        self.computed = false;
    }

    /// Applies one JOSM multikey action to a row. Returns whether it ran.
    pub fn apply_multikey(&mut self, action: FilterAction, index: usize) -> bool {
        let Some(entry) = self.entries.get_mut(index) else {
            return false;
        };
        match action {
            FilterAction::Enable => entry.enabled = !entry.enabled,
            FilterAction::Hide => {
                entry.mode = match entry.mode {
                    FilterMode::Hide => FilterMode::Disable,
                    FilterMode::Disable => FilterMode::Hide,
                }
            }
        }
        self.last_action = Some((action, index));
        self.computed = false;
        true
    }

    /// Repeats the last multikey action for the same action kind, JOSM's
    /// "press the shortcut twice" shortcut.
    pub fn repeat_multikey(&mut self, action: FilterAction) -> bool {
        let Some((last, index)) = self.last_action else {
            return false;
        };
        if last != action {
            return false;
        }
        self.apply_multikey(action, index)
    }

    /// The rows' current signature, so an unchanged list skips matching.
    fn signature(&self) -> u64 {
        let mut hasher = DefaultHasher::new();
        for entry in &self.entries {
            entry.enabled.hash(&mut hasher);
            entry.expression.hash(&mut hasher);
            entry.mode.key().hash(&mut hasher);
            entry.inverted.hash(&mut hasher);
        }
        hasher.finish()
    }

    /// Recomputes the marks when the data set, its revision or the filter
    /// list changed. Returns whether the marks changed and the selection must
    /// be pruned.
    pub fn refresh(&mut self, data: &DataSet, revision: u64) -> bool {
        let signature = self.signature();
        let identity = data as *const DataSet as usize;
        if self.computed
            && self.revision == revision
            && self.identity == identity
            && self.signature == signature
        {
            return false;
        }
        self.marks = compute_marks(data, &self.entries);
        self.computed = true;
        self.revision = revision;
        self.identity = identity;
        self.signature = signature;
        true
    }
}

/// Applies every enabled filter to the data set.
///
/// The direct matches are extended with JOSM's inheritance rules
/// (`FilterMatcher`): a hidden multipolygon hides its untagged member ways, a
/// hidden way hides its untagged nodes, and an inverted (show-only) filter
/// keeps the members of a matching multipolygon and the nodes of a matching
/// way visible. A primitive hidden by an inverted filter alone is "passive" and
/// becomes visible again when any parent way or multipolygon is visible.
pub fn compute_marks(data: &DataSet, entries: &[FilterEntry]) -> FilterMarks {
    // No enabled filter marks anything. Avoid the inheritance passes below:
    // they walk every way and node, which is noticeable on a country extract.
    if !entries.iter().any(|entry| entry.enabled) {
        return FilterMarks::default();
    }
    let mut hidden = MarksByExplicit::default();
    let mut disabled = MarksByExplicit::default();
    let mut keep_visible = HashSet::new();
    for entry in entries.iter().filter(|entry| entry.enabled) {
        let Ok(query) = SearchQuery::parse(&entry.expression) else {
            continue;
        };
        let matches: HashSet<PrimitiveRef> =
            query.select(data, &[]).into_iter().map(Into::into).collect();
        let target = match entry.mode {
            FilterMode::Hide => &mut hidden,
            FilterMode::Disable => &mut disabled,
        };
        if entry.inverted {
            // Keep the nodes of a visible way editable: a road has no
            // highway tag on its nodes, but they must stay visible when the
            // inverted filter shows the road. Multipolygon members are kept
            // visible by the parent check below.
            for way in data.ways.values().filter(|way| !way.deleted) {
                let reference = PrimitiveRef::Way(way.id);
                if matches.contains(&reference) {
                    keep_visible.extend(
                        way.nodes.iter().copied().map(PrimitiveRef::Node),
                    );
                }
            }
            for primitive in live_primitives(data) {
                if !matches.contains(&primitive) {
                    target.passive.insert(primitive);
                }
            }
        } else {
            for primitive in &matches {
                target.explicit.insert(*primitive);
            }
        }
    }

    let mut marks = FilterMarks {
        hidden: hidden.all(),
        disabled: disabled.all(),
    };
    // Nothing matched: no inheritance to do either.
    if marks.hidden.is_empty() && marks.disabled.is_empty() {
        return FilterMarks::default();
    }
    // Build the multipolygon parent index once instead of scanning every
    // relation for every way (quadratic on large extracts).
    let multipolygon_parents = multipolygon_parent_ways(data);
    inherit_relation_members(
        &multipolygon_parents,
        data,
        &mut marks.hidden,
        &mut hidden.explicit,
    );
    inherit_relation_members(
        &multipolygon_parents,
        data,
        &mut marks.disabled,
        &mut disabled.explicit,
    );
    inherit_way_nodes(data, &mut marks.hidden, &hidden.explicit);
    inherit_way_nodes(data, &mut marks.disabled, &disabled.explicit);

    for node in &keep_visible {
        marks.hidden.remove(node);
        marks.disabled.remove(node);
    }
    // Hidden wins when two filters disagree.
    for primitive in &marks.hidden {
        marks.disabled.remove(primitive);
    }
    marks
}

/// Ways that are a member of at least one multipolygon/boundary relation,
/// mapped to their parent relation ids. Built once per filter run so the
/// inheritance pass is linear in members instead of ways × relations.
fn multipolygon_parent_ways(data: &DataSet) -> std::collections::HashMap<i64, Vec<i64>> {
    let mut parents: std::collections::HashMap<i64, Vec<i64>> =
        std::collections::HashMap::new();
    for relation in data
        .relations
        .values()
        .filter(|relation| !relation.deleted && is_multipolygon(&relation.tags))
    {
        for member in &relation.members {
            if member.kind == "way" {
                parents.entry(member.id).or_default().push(relation.id);
            }
        }
    }
    parents
}

/// The primitives matched by non-inverted filters and by inverted ones.
#[derive(Clone, Debug, Default)]
struct MarksByExplicit {
    explicit: HashSet<PrimitiveRef>,
    passive: HashSet<PrimitiveRef>,
}

impl MarksByExplicit {
    fn all(&self) -> HashSet<PrimitiveRef> {
        self.explicit.union(&self.passive).copied().collect()
    }
}

/// `IPrimitive.isMultipolygon`: a `type=multipolygon` or `type=boundary`
/// relation (the boundary type also forms multipolygon areas in the renderer).
fn is_multipolygon(tags: &rosm_core::model::Tags) -> bool {
    matches!(tags.get("type"), Some("multipolygon") | Some("boundary"))
}

/// Hides (or disables) the untagged member ways of a filtered multipolygon,
/// and keeps a passively filtered member way visible while one of its
/// multipolygon parents is visible.
fn inherit_relation_members(
    multipolygon_parents: &std::collections::HashMap<i64, Vec<i64>>,
    data: &DataSet,
    marks: &mut HashSet<PrimitiveRef>,
    explicit: &mut HashSet<PrimitiveRef>,
) {
    for (way_id, parent_ids) in multipolygon_parents {
        let Some(way) = data.ways.get(way_id).filter(|way| !way.deleted) else {
            continue;
        };
        let reference = PrimitiveRef::Way(*way_id);
        let all_hidden = parent_ids
            .iter()
            .all(|id| marks.contains(&PrimitiveRef::Relation(*id)));
        let any_explicit = parent_ids
            .iter()
            .any(|id| explicit.contains(&PrimitiveRef::Relation(*id)));
        if marks.contains(&reference) {
            if !explicit.contains(&reference) && !all_hidden {
                marks.remove(&reference);
            }
        } else if !rosm_core::validation::is_tagged(&way.tags)
            && all_hidden
            && any_explicit
        {
            marks.insert(reference);
            // The way is hidden because its parent is; its nodes inherit it.
            explicit.insert(reference);
        }
    }
}

/// Hides the untagged nodes of a filtered way, and keeps a passively filtered
/// node visible while one of its parent ways is visible.
fn inherit_way_nodes(
    data: &DataSet,
    marks: &mut HashSet<PrimitiveRef>,
    explicit: &HashSet<PrimitiveRef>,
) {
    let mut parents: std::collections::HashMap<i64, Vec<i64>> = std::collections::HashMap::new();
    for way in data.ways.values().filter(|way| !way.deleted) {
        for node in &way.nodes {
            parents.entry(*node).or_default().push(way.id);
        }
    }
    for node in data.nodes.values().filter(|node| !node.deleted) {
        let reference = PrimitiveRef::Node(node.id);
        let Some(ways) = parents.get(&node.id) else {
            continue;
        };
        let all_hidden = ways
            .iter()
            .all(|way| marks.contains(&PrimitiveRef::Way(*way)));
        let any_explicit = ways
            .iter()
            .any(|way| explicit.contains(&PrimitiveRef::Way(*way)));
        if marks.contains(&reference) {
            if !explicit.contains(&reference)
                && ways
                    .iter()
                    .any(|way| !marks.contains(&PrimitiveRef::Way(*way)))
            {
                marks.remove(&reference);
            }
        } else if !rosm_core::validation::is_tagged(&node.tags)
            && all_hidden
            && any_explicit
        {
            marks.insert(reference);
        }
    }
}

fn live_primitives(data: &DataSet) -> impl Iterator<Item = PrimitiveRef> + '_ {
    data.nodes
        .values()
        .filter(|node| !node.deleted)
        .map(|node| PrimitiveRef::Node(node.id))
        .chain(
            data.ways
                .values()
                .filter(|way| !way.deleted)
                .map(|way| PrimitiveRef::Way(way.id)),
        )
        .chain(
            data.relations
                .values()
                .filter(|relation| !relation.deleted)
                .map(|relation| PrimitiveRef::Relation(relation.id)),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data() -> DataSet {
        rosm_core::xml::parse_str(
            "<osm version='0.6'>
               <node id='1' lat='1' lon='1'><tag k='amenity' v='cafe'/></node>
               <node id='2' lat='2' lon='2'/>
               <node id='3' lat='3' lon='3'><tag k='name' v='Corner'/></node>
               <node id='4' lat='4' lon='4'/>
               <way id='10'>
                 <nd ref='1'/><nd ref='2'/>
                 <tag k='highway' v='residential'/>
               </way>
               <way id='11'>
                 <nd ref='3'/><nd ref='4'/>
                 <tag k='building' v='yes'/>
               </way>
               <relation id='20'>
                 <member type='way' ref='10' role=''/>
                 <tag k='type' v='route'/>
               </relation>
             </osm>",
        )
    }

    #[test]
    fn hide_flags_matches_and_untagged_way_nodes() {
        let marks = compute_marks(&data(), &[FilterEntry::new("building", FilterMode::Hide)]);
        assert!(marks.hidden.contains(&PrimitiveRef::Way(11)));
        assert!(marks.hidden.contains(&PrimitiveRef::Node(4)), "untagged node");
        assert!(!marks.hidden.contains(&PrimitiveRef::Node(3)), "tagged node stays");
        assert!(!marks.hidden.contains(&PrimitiveRef::Way(10)));
        assert!(marks.disabled.is_empty());
    }

    #[test]
    fn disable_keeps_the_primitive_visible_but_flagged() {
        let marks = compute_marks(&data(), &[FilterEntry::new("building", FilterMode::Disable)]);
        assert!(marks.disabled.contains(&PrimitiveRef::Way(11)));
        assert!(marks.hidden.is_empty());
        assert!(
            marks.disabled.contains(&PrimitiveRef::Node(4)),
            "an untagged node inherits its explicitly disabled parent way"
        );
        assert!(
            !marks.disabled.contains(&PrimitiveRef::Node(3)),
            "a tagged node of the way stays enabled"
        );
    }

    #[test]
    fn inverted_keeps_matches_and_their_way_nodes() {
        let mut entry = FilterEntry::new("highway", FilterMode::Hide);
        entry.inverted = true;
        let marks = compute_marks(&data(), &[entry]);
        assert!(!marks.hidden.contains(&PrimitiveRef::Way(10)), "highway stays");
        assert!(!marks.hidden.contains(&PrimitiveRef::Node(2)), "node of a kept way");
        assert!(marks.hidden.contains(&PrimitiveRef::Way(11)));
        assert!(marks.hidden.contains(&PrimitiveRef::Relation(20)), "route relation filtered");
    }

    #[test]
    fn disabled_entries_and_hidden_winning_over_disabled() {
        let mut disabled = FilterEntry::new("building", FilterMode::Disable);
        disabled.enabled = false;
        let entries = vec![
            disabled,
            FilterEntry::new("building", FilterMode::Disable),
            FilterEntry::new("type:way", FilterMode::Hide),
        ];
        let marks = compute_marks(&data(), &entries);
        assert!(marks.hidden.contains(&PrimitiveRef::Way(11)));
        assert!(!marks.disabled.contains(&PrimitiveRef::Way(11)));
    }

    #[test]
    fn state_adds_only_valid_expressions_and_round_trips_its_rows() {
        let mut state = FilterState::default();
        state.new_expression = "".to_owned();
        assert!(state.add().is_err());
        state.new_expression = "highway=(unclosed".to_owned();
        assert!(state.add().is_err());
        state.new_expression = "highway=residential".to_owned();
        state.new_mode = FilterMode::Disable;
        state.new_inverted = true;
        state.add().unwrap();
        assert_eq!(state.entries.len(), 1);
        assert!(state.new_expression.is_empty());

        let encoded = state.encoded();
        assert_eq!(encoded, vec!["1|disable|1|highway=residential"]);
        let mut restored = FilterState::default();
        restored.restore(&encoded);
        assert_eq!(restored.entries, state.entries);
        assert_eq!(FilterEntry::decode("0|hide|0|"), None);
        assert_eq!(FilterEntry::decode("broken"), None);
    }

    #[test]
    fn no_enabled_filter_returns_empty_marks_without_inheritance() {
        let data = data();
        let marks = compute_marks(&data, &[]);
        assert!(marks.hidden.is_empty());
        assert!(marks.disabled.is_empty());
        let disabled = FilterEntry {
            enabled: false,
            ..FilterEntry::new("building", FilterMode::Hide)
        };
        assert!(compute_marks(&data, &[disabled]).hidden.is_empty());
    }

    #[test]
    fn multipolygon_parents_are_indexed_once_per_way() {
        let data = rosm_core::xml::parse_str(
            "<osm version='0.6'>
               <node id='1' lat='1' lon='1'/>
               <node id='2' lat='2' lon='2'/>
               <way id='10'><nd ref='1'/><nd ref='2'/></way>
               <relation id='20'>
                 <member type='way' ref='10' role='outer'/>
                 <tag k='type' v='multipolygon'/>
               </relation>
               <relation id='21'>
                 <member type='way' ref='10' role='inner'/>
                 <tag k='type' v='boundary'/>
               </relation>
             </osm>",
        );
        let parents = multipolygon_parent_ways(&data);
        assert_eq!(parents.get(&10), Some(&vec![20, 21]));
    }

    #[test]
    fn refresh_recomputes_only_when_data_or_filters_change() {
        let data = data();
        let mut state = FilterState::default();
        state.entries = vec![FilterEntry::new("building", FilterMode::Hide)];
        assert!(state.refresh(&data, 1));
        assert!(!state.refresh(&data, 1), "cached");
        assert!(state.refresh(&data, 2), "revision changed");
        state.entries.push(FilterEntry::new("railway", FilterMode::Disable));
        assert!(state.refresh(&data, 2), "filters changed");
    }

    #[test]
    fn hidden_multipolygon_hides_untagged_members_and_their_nodes() {
        let data = rosm_core::xml::parse_str(
            "<osm version='0.6'>
               <node id='1' lat='1' lon='1'/>
               <node id='2' lat='2' lon='2'/>
               <node id='3' lat='3' lon='3'/>
               <way id='10'><nd ref='1'/><nd ref='2'/><nd ref='1'/></way>
               <way id='11'><nd ref='2'/><nd ref='3'/><tag k='name' v='Kept'/></way>
               <relation id='20'>
                 <member type='way' ref='10' role='outer'/>
                 <member type='way' ref='11' role='outer'/>
                 <tag k='type' v='multipolygon'/>
                 <tag k='natural' v='water'/>
               </relation>
             </osm>",
        );
        let marks = compute_marks(&data, &[FilterEntry::new("natural=water", FilterMode::Hide)]);
        assert!(marks.hidden.contains(&PrimitiveRef::Relation(20)));
        assert!(
            marks.hidden.contains(&PrimitiveRef::Way(10)),
            "untagged member way inherits"
        );
        assert!(
            marks.hidden.contains(&PrimitiveRef::Node(1)),
            "node of the inherited member way"
        );
        assert!(
            !marks.hidden.contains(&PrimitiveRef::Way(11)),
            "a tagged member way stays visible"
        );
    }

    #[test]
    fn inverted_multipolygon_filter_keeps_members_visible() {
        let data = rosm_core::xml::parse_str(
            "<osm version='0.6'>
               <node id='1' lat='1' lon='1'/>
               <node id='2' lat='2' lon='2'/>
               <node id='3' lat='3' lon='3'/>
               <way id='10'><nd ref='1'/><nd ref='2'/></way>
               <way id='11'><nd ref='2'/><nd ref='3'/></way>
               <relation id='20'>
                 <member type='way' ref='10' role='outer'/>
                 <tag k='type' v='multipolygon'/>
                 <tag k='natural' v='water'/>
               </relation>
             </osm>",
        );
        let mut entry = FilterEntry::new("natural=water", FilterMode::Hide);
        entry.inverted = true;
        let marks = compute_marks(&data, &[entry]);
        assert!(!marks.hidden.contains(&PrimitiveRef::Relation(20)));
        assert!(
            !marks.hidden.contains(&PrimitiveRef::Way(10)),
            "member way of a shown multipolygon"
        );
        assert!(!marks.hidden.contains(&PrimitiveRef::Node(1)));
        assert!(marks.hidden.contains(&PrimitiveRef::Way(11)), "other way hidden");
    }

    #[test]
    fn a_shared_node_stays_when_one_parent_way_is_visible() {
        let data = rosm_core::xml::parse_str(
            "<osm version='0.6'>
               <node id='1' lat='1' lon='1'/>
               <node id='2' lat='2' lon='2'/>
               <way id='10'><nd ref='1'/><nd ref='2'/><tag k='building' v='yes'/></way>
               <way id='11'><nd ref='1'/><nd ref='2'/><tag k='highway' v='residential'/></way>
             </osm>",
        );
        let marks = compute_marks(&data, &[FilterEntry::new("building", FilterMode::Hide)]);
        assert!(marks.hidden.contains(&PrimitiveRef::Way(10)));
        assert!(
            !marks.hidden.contains(&PrimitiveRef::Node(1)),
            "the highway still uses the node"
        );
    }

    #[test]
    fn filters_round_trip_through_the_config_file() {
        let mut state = FilterState::default();
        state.entries = vec![
            FilterEntry::new("building", FilterMode::Disable),
            FilterEntry {
                enabled: false,
                expression: "highway=\"a|b\"".to_owned(),
                mode: FilterMode::Hide,
                inverted: true,
            },
        ];
        let mut saved = crate::settings::SavedSettings::default();
        saved.filters = state.encoded();
        let text = saved.to_text();
        let parsed = crate::settings::SavedSettings::parse(&text).unwrap();
        let mut restored = FilterState::default();
        restored.restore(&parsed.filters);
        assert_eq!(restored.entries, state.entries);
    }

    #[test]
    fn rows_can_move_and_be_removed() {
        let mut state = FilterState::default();
        state.entries = vec![
            FilterEntry::new("a", FilterMode::Hide),
            FilterEntry::new("b", FilterMode::Hide),
            FilterEntry::new("c", FilterMode::Hide),
        ];
        state.move_down(0);
        assert_eq!(state.entries[1].expression, "a");
        assert_eq!(state.selected, Some(1));
        state.move_up(2);
        assert_eq!(state.entries[1].expression, "c");
        state.remove(0);
        assert_eq!(state.entries.len(), 2);
        state.clear();
        assert!(state.entries.is_empty());
    }

    #[test]
    fn multikey_actions_toggle_enabled_and_hiding_and_repeat() {
        let mut state = FilterState::default();
        state.entries = vec![
            FilterEntry::new("building", FilterMode::Hide),
            FilterEntry::new("highway", FilterMode::Disable),
        ];
        assert!(state.apply_multikey(FilterAction::Enable, 0));
        assert!(!state.entries[0].enabled);
        assert!(state.repeat_multikey(FilterAction::Enable));
        assert!(state.entries[0].enabled, "repeat toggles the same row back");

        assert!(state.apply_multikey(FilterAction::Hide, 0));
        assert_eq!(state.entries[0].mode, FilterMode::Disable);
        assert!(state.repeat_multikey(FilterAction::Hide));
        assert_eq!(state.entries[0].mode, FilterMode::Hide);
        assert!(
            !state.repeat_multikey(FilterAction::Enable),
            "a different action does not repeat"
        );
        assert!(!state.apply_multikey(FilterAction::Hide, 9));
    }

    #[test]
    fn multikey_labels_match_josm_numbering() {
        assert_eq!(multikey_label(0), Some('1'));
        assert_eq!(multikey_label(8), Some('9'));
        assert_eq!(multikey_label(9), Some('0'));
        assert_eq!(multikey_label(10), Some('A'));
        assert_eq!(multikey_label(35), Some('Z'));
        assert_eq!(multikey_label(36), None);
    }

    #[test]
    fn a_layer_switch_with_the_same_revision_recomputes_the_marks() {
        let a = rosm_core::xml::parse_str(
            "<osm version='0.6'><node id='1' lat='0' lon='0'/>\
             <way id='10'><nd ref='1'/><tag k='building' v='yes'/></way></osm>",
        );
        let b = rosm_core::xml::parse_str(
            "<osm version='0.6'><node id='2' lat='0' lon='0'/>\
             <way id='20'><nd ref='2'/><tag k='highway' v='primary'/></way></osm>",
        );
        let mut state = FilterState::default();
        state.entries = vec![FilterEntry::new("building", FilterMode::Hide)];
        assert!(state.refresh(&a, 0));
        assert!(!state.refresh(&a, 0), "the same data set is cached");
        // Another layer's editor is also at revision 0; its marks must not be
        // served from the first layer's cache.
        assert!(state.refresh(&b, 0), "a different data set recomputes");
        assert!(
            state.marks().hidden.is_empty(),
            "the second layer has no building to hide"
        );
    }
}
