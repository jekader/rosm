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
    marks: FilterMarks,
    signature: u64,
    revision: u64,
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
        self.computed = false;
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

    /// Recomputes the marks when the data revision or the filter list changed.
    /// Returns whether the marks changed and the selection must be pruned.
    pub fn refresh(&mut self, data: &DataSet, revision: u64) -> bool {
        let signature = self.signature();
        if self.computed && self.revision == revision && self.signature == signature {
            return false;
        }
        self.marks = compute_marks(data, &self.entries);
        self.computed = true;
        self.revision = revision;
        self.signature = signature;
        true
    }
}

/// Applies every enabled filter to the data set.
pub fn compute_marks(data: &DataSet, entries: &[FilterEntry]) -> FilterMarks {
    let mut marks = FilterMarks::default();
    let mut keep_visible = HashSet::new();
    for entry in entries.iter().filter(|entry| entry.enabled) {
        let Ok(query) = SearchQuery::parse(&entry.expression) else {
            continue;
        };
        let matches: HashSet<PrimitiveRef> =
            query.select(data, &[]).into_iter().map(Into::into).collect();
        if entry.inverted {
            // Keep the nodes of a visible way editable: a road has no
            // highway tag on its nodes, but they must stay visible when the
            // inverted filter shows the road.
            for way in data.ways.values().filter(|way| !way.deleted) {
                let reference = PrimitiveRef::Way(way.id);
                if matches.contains(&reference) {
                    keep_visible.extend(
                        way.nodes
                            .iter()
                            .copied()
                            .map(PrimitiveRef::Node),
                    );
                }
            }
            for primitive in live_primitives(data) {
                if !matches.contains(&primitive) {
                    flag(&mut marks, primitive, entry.mode);
                }
            }
        } else {
            for primitive in &matches {
                flag(&mut marks, *primitive, entry.mode);
            }
        }
    }

    // A hidden way hides its untagged nodes, so a landuse or building filter
    // does not leave a cloud of loose dots.
    for way in data.ways.values().filter(|way| !way.deleted) {
        if marks.hidden.contains(&PrimitiveRef::Way(way.id)) {
            for node in &way.nodes {
                let untagged = data
                    .node(*node)
                    .is_some_and(|node| node.tags.is_empty() && !node.deleted);
                if untagged {
                    marks.hidden.insert(PrimitiveRef::Node(*node));
                }
            }
        }
    }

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

fn flag(marks: &mut FilterMarks, primitive: PrimitiveRef, mode: FilterMode) {
    match mode {
        FilterMode::Hide => {
            marks.hidden.insert(primitive);
        }
        FilterMode::Disable => {
            marks.disabled.insert(primitive);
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
        assert!(!marks.disabled.contains(&PrimitiveRef::Node(4)), "only hidden inherits nodes");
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
}
