//! Undoable edit commands for the headless editor core.
//!
//! A command is expressed as a mutation of the [`DataSet`] plus the id generator. The editor
//! records copy-on-write snapshots before and after each command; undo restores the "before"
//! snapshot and redo the "after" one. That gives exact undo/redo for composite operations (split, combine,
//! merge) without reimplementing JOSM's command tree. The primitive ids are never rewound, so
//! ids stay unique across undo/redo, matching JOSM's per-type `UniqueIdGenerator`.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::ops::{Deref, DerefMut};
use std::sync::Arc;

use crate::model::{DataSet, IdGenerator, Member, Node, Relation, Tags, Way};
use crate::plugin::{MapModeId, MapModeOp};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditError(pub String);

impl fmt::Display for EditError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for EditError {}

fn err<T>(message: impl Into<String>) -> Result<T, EditError> {
    Err(EditError(message.into()))
}

#[derive(Clone, Debug, Default)]
pub struct Clipboard {
    pub nodes: Vec<Node>,
    pub ways: Vec<Way>,
    pub relations: Vec<Relation>,
}

impl Clipboard {
    /// Copies the primitives and everything they reference (JOSM's
    /// `PrimitiveTransferData.getDataWithReferences`): a way brings its nodes,
    /// a relation brings its members recursively. Deleted primitives are skipped.
    pub fn copy(data: &DataSet, primitives: &[Primitive]) -> Result<Self, EditError> {
        let mut nodes: Vec<i64> = Vec::new();
        let mut ways: Vec<i64> = Vec::new();
        let mut relations: Vec<i64> = Vec::new();
        let mut queue: Vec<Primitive> = primitives.to_vec();
        while let Some(primitive) = queue.pop() {
            match primitive {
                Primitive::Node(id) => {
                    if data.node(id).is_some_and(|node| !node.deleted) && !nodes.contains(&id) {
                        nodes.push(id);
                    }
                }
                Primitive::Way(id) => {
                    if let Some(way) = data.way(id).filter(|way| !way.deleted)
                        && !ways.contains(&id)
                    {
                        ways.push(id);
                        queue.extend(way.nodes.iter().map(|node| Primitive::Node(*node)));
                    }
                }
                Primitive::Relation(id) => {
                    if let Some(relation) = data.relation(id).filter(|relation| !relation.deleted)
                        && !relations.contains(&id)
                    {
                        relations.push(id);
                        for member in &relation.members {
                            queue.push(match member.kind.as_str() {
                                "way" => Primitive::Way(member.id),
                                "relation" => Primitive::Relation(member.id),
                                _ => Primitive::Node(member.id),
                            });
                        }
                    }
                }
            }
        }
        if nodes.is_empty() && ways.is_empty() && relations.is_empty() {
            return err("nothing to copy");
        }
        // Deterministic order, like JOSM's dataset order.
        nodes.sort_unstable();
        ways.sort_unstable();
        relations.sort_unstable();
        Ok(Self {
            nodes: nodes
                .into_iter()
                .filter_map(|id| data.node(id).cloned())
                .collect(),
            ways: ways
                .into_iter()
                .filter_map(|id| data.way(id).cloned())
                .collect(),
            relations: relations
                .into_iter()
                .filter_map(|id| data.relation(id).cloned())
                .collect(),
        })
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty() && self.ways.is_empty() && self.relations.is_empty()
    }

    pub fn len(&self) -> usize {
        self.nodes.len() + self.ways.len() + self.relations.len()
    }

    /// Centre of the copied nodes' bounding box, for paste-at-pointer.
    pub fn center(&self) -> Option<(f64, f64)> {
        let first = self.nodes.first()?;
        let (mut min_lat, mut min_lon) = (first.lat, first.lon);
        let (mut max_lat, mut max_lon) = (first.lat, first.lon);
        for node in &self.nodes {
            min_lat = min_lat.min(node.lat);
            min_lon = min_lon.min(node.lon);
            max_lat = max_lat.max(node.lat);
            max_lon = max_lon.max(node.lon);
        }
        Some(((min_lat + max_lat) / 2.0, (min_lon + max_lon) / 2.0))
    }

    /// The tags shared by every copied primitive (same key and value everywhere),
    /// the tags JOSM's tag-only paste applies without asking about conflicts.
    pub fn common_tags(&self) -> Tags {
        let all = self
            .nodes
            .iter()
            .map(|node| &node.tags)
            .chain(self.ways.iter().map(|way| &way.tags))
            .chain(self.relations.iter().map(|relation| &relation.tags));
        let mut common: Option<Vec<(String, String)>> = None;
        for tags in all {
            let entries: Vec<(String, String)> = tags
                .iter()
                .map(|(key, value)| (key.to_string(), value.to_string()))
                .collect();
            common = Some(match common {
                None => entries,
                Some(previous) => previous
                    .into_iter()
                    .filter(|entry| entries.contains(entry))
                    .collect(),
            });
        }
        let mut result = Tags::new();
        for (key, value) in common.unwrap_or_default() {
            result.put(key, value);
        }
        result
    }
}

/// What a reference-aware delete changed, for the GUI status line and tests.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DeleteReport {
    /// Every primitive that was marked deleted, in the order it was collected.
    pub deleted: Vec<Primitive>,
    /// Ways that lost node references but stayed alive.
    pub changed_ways: Vec<i64>,
    /// Relations that lost member references but stayed alive.
    pub changed_relations: Vec<i64>,
}

/// One entry of the undo/redo history, for the command stack dialog.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryEntry {
    /// The command's label, e.g. "Move nodes".
    pub label: String,
    /// True for commands that were undone and can be redone.
    pub undone: bool,
}

/// What merging a download into the current document changed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MergeReport {
    /// Primitives that were not in the document before.
    pub added: usize,
    /// Primitives replaced by the server's version.
    pub updated: usize,
    /// Local primitives kept because they have unsaved changes.
    pub kept_local: Vec<Primitive>,
}

/// What merging another data layer into the document changed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MergeLayerReport {
    /// Primitives that were not in the document before.
    pub added: usize,
    /// Primitives whose target version was replaced by the source version.
    pub updated: usize,
    /// Primitives kept as they were because the two versions conflict.
    pub conflicts: Vec<Primitive>,
}

/// What a join-areas command produced.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct JoinAreasReport {
    /// The multipolygon relation created, when the result needed one.
    pub relation: Option<i64>,
    /// The outer and inner ways of the result.
    pub ways: Vec<i64>,
}

/// One selection change a plugin map-mode event asked for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MapModeSelectionOp {
    /// Add one primitive to the selection.
    Select(Primitive),
    /// Empty the selection.
    Clear,
}

/// What applying a plugin map-mode event's ops changed.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MapModeEditReport {
    /// Nodes created by `add_node`, `insert_node` and by new coordinates in
    /// `add_way`.
    pub nodes_added: Vec<i64>,
    pub ways_added: Vec<i64>,
    /// Existing ways changed by an `insert_node` op.
    pub ways_changed: Vec<i64>,
    /// Primitives whose tags were changed.
    pub tags_changed: Vec<Primitive>,
    /// Relations whose member list changed (ABI v2.4).
    pub members_changed: Vec<i64>,
    /// Primitives marked deleted (ABI v2.4).
    pub deleted: Vec<Primitive>,
    /// Selection changes in the order the guest asked for them.
    pub selection: Vec<MapModeSelectionOp>,
    /// Texts of the `message` ops.
    pub messages: Vec<String>,
}


fn member_primitive(member: &Member) -> Primitive {
    match member.kind.as_str() {
        "way" => Primitive::Way(member.id),
        "relation" => Primitive::Relation(member.id),
        _ => Primitive::Node(member.id),
    }
}

/// The validated, de-duplicated input of a delete command. Already deleted primitives
/// are an error, like JOSM's `DeleteCommand` consistency check.
fn unique_live(data: &DataSet, primitives: &[Primitive]) -> Result<Vec<Primitive>, EditError> {
    let mut out: Vec<Primitive> = Vec::new();
    for primitive in primitives {
        if out.contains(primitive) {
            continue;
        }
        let live = match *primitive {
            Primitive::Node(id) => data.node(id).is_some_and(|node| !node.deleted),
            Primitive::Way(id) => data.way(id).is_some_and(|way| !way.deleted),
            Primitive::Relation(id) => data.relation(id).is_some_and(|relation| !relation.deleted),
        };
        if !live {
            return err(format!(
                "{} {} does not exist or is already deleted",
                match primitive {
                    Primitive::Node(_) => "node",
                    Primitive::Way(_) => "way",
                    Primitive::Relation(_) => "relation",
                },
                primitive.id()
            ));
        }
        out.push(*primitive);
    }
    if out.is_empty() {
        return err("nothing to delete");
    }
    Ok(out)
}

fn mark_deleted(data: &mut DataSet, primitive: Primitive) {
    match primitive {
        Primitive::Node(id) => {
            if let Some(node) = data.node_mut(id) {
                node.deleted = true;
                node.modified = true;
            }
        }
        Primitive::Way(id) => {
            if let Some(way) = data.way_mut(id) {
                way.deleted = true;
                way.nodes.clear();
                way.modified = true;
            }
        }
        Primitive::Relation(id) => {
            if let Some(relation) = data.relation_mut(id) {
                relation.deleted = true;
                relation.members.clear();
                relation.modified = true;
            }
        }
    }
}

/// The JSON type name of a primitive.
fn primitive_kind(primitive: Primitive) -> &'static str {
    match primitive {
        Primitive::Node(_) => "node",
        Primitive::Way(_) => "way",
        Primitive::Relation(_) => "relation",
    }
}

/// Whether the primitive exists in the data set and is not deleted.
fn primitive_is_live(data: &DataSet, primitive: Primitive) -> bool {
    match primitive {
        Primitive::Node(id) => data.node(id).is_some_and(|node| !node.deleted),
        Primitive::Way(id) => data.way(id).is_some_and(|way| !way.deleted),
        Primitive::Relation(id) => data.relation(id).is_some_and(|relation| !relation.deleted),
    }
}

/// Validates a map-mode ref name (`insert_node`/`add_node`/`add_way` `as`).
fn check_map_mode_ref(name: &str) -> Result<(), EditError> {
    if name.is_empty()
        || name.len() > crate::plugin::MAX_MAP_MODE_REF_BYTES
        || name.chars().any(char::is_control)
    {
        return err(format!("invalid map-mode ref `{name}`"));
    }
    Ok(())
}

/// Declares a ref for later ops of the same event, refusing a duplicate name
/// or a declaration over the per-event cap.
fn declare_map_mode_ref(
    refs: &mut BTreeMap<String, Primitive>,
    name: &Option<String>,
    primitive: Primitive,
) -> Result<(), EditError> {
    let Some(name) = name else {
        return Ok(());
    };
    check_map_mode_ref(name)?;
    if refs.contains_key(name) {
        return err(format!("ref `{name}` is declared twice"));
    }
    if refs.len() >= crate::plugin::MAX_MAP_MODE_REFS {
        return err(format!(
            "more than {} map-mode refs",
            crate::plugin::MAX_MAP_MODE_REFS
        ));
    }
    refs.insert(name.clone(), primitive);
    Ok(())
}

/// Resolves a membership/delete op id against the refs of this event, checking
/// that the declared type matches.
fn resolve_map_mode_id(
    refs: &BTreeMap<String, Primitive>,
    kind: &str,
    id: &MapModeId,
) -> Result<Primitive, EditError> {
    let primitive = match id {
        MapModeId::Id(id) => match kind {
            "node" => Primitive::Node(*id),
            "way" => Primitive::Way(*id),
            "relation" => Primitive::Relation(*id),
            other => return err(format!("unknown primitive type `{other}`")),
        },
        MapModeId::Ref(name) => {
            check_map_mode_ref(name)?;
            match refs.get(name) {
                Some(primitive) => *primitive,
                None => return err(format!("unknown ref `{name}`")),
            }
        }
    };
    if primitive_kind(primitive) != kind {
        return err(format!(
            "the op names a {kind} but the ref is a {}",
            primitive_kind(primitive)
        ));
    }
    Ok(primitive)
}


/// A fresh node at the same place with the same tags, like JOSM's
/// `new Node(originalNode, true)` inside `UnGlueAction`.
fn clone_node(data: &mut DataSet, ids: &mut IdGenerator, node: i64) -> i64 {
    let original = data.node(node).expect("node checked by the caller").clone();
    let id = ids.new_node();
    let mut clone = Node::new(id, original.lat, original.lon);
    clone.tags = original.tags;
    clone.modified = true;
    data.insert_node(clone);
    id
}

/// The insertion position for a node added between `nodes[index]` and `nodes[index + 1]`.
/// A closed way's wrap-around segment inserts before the repeated first node so the way
/// stays closed.
fn insert_position(data: &DataSet, way: i64, index: usize) -> Result<usize, EditError> {
    let Some(target) = data.way(way) else {
        return err(format!("way {way} does not exist"));
    };
    if target.deleted {
        return err(format!("way {way} is deleted"));
    }
    let len = target.nodes.len();
    if len < 2 {
        return err(format!("way {way} has no segments"));
    }
    // `index < len - 1` also rejects usize::MAX without overflowing on the
    // `index + 1` below (a scripted segment index is not trusted).
    if index < len - 1 {
        return Ok(index + 1);
    }
    if index == len - 1 && target.is_closed() {
        return Ok(len - 1);
    }
    err(format!("segment {index} is not part of way {way}"))
}

/// A primitive reference used by tag edits and deletes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Primitive {
    Node(i64),
    Way(i64),
    Relation(i64),
}

impl Primitive {
    pub fn id(self) -> i64 {
        match self {
            Primitive::Node(id) | Primitive::Way(id) | Primitive::Relation(id) => id,
        }
    }
}

/// Bridges a validator primitive to the editor's own reference type.
fn to_editor_primitive(primitive: crate::validation::Primitive) -> Primitive {
    match primitive {
        crate::validation::Primitive::Node(id) => Primitive::Node(id),
        crate::validation::Primitive::Way(id) => Primitive::Way(id),
        crate::validation::Primitive::Relation(id) => Primitive::Relation(id),
    }
}

/// The kind and id of a validator primitive, for member matching.
fn validation_ref(primitive: &crate::validation::Primitive) -> (&'static str, i64) {
    match primitive {
        crate::validation::Primitive::Node(id) => ("node", *id),
        crate::validation::Primitive::Way(id) => ("way", *id),
        crate::validation::Primitive::Relation(id) => ("relation", *id),
    }
}

#[derive(Clone, Debug)]
struct UndoEntry {
    label: String,
    before: Arc<DataSet>,
    after: Arc<DataSet>,
}

/// Copy-on-write wrapper around the editor's [`DataSet`].
///
/// Undo/redo used to deep-clone the whole country extract twice per edit
/// (before and after the mutation) and again on every undo or redo, which cost
/// about 140 ms per edit on the Liechtenstein extract. The snapshots now share
/// one `Arc`: taking one is a refcount bump, and the first mutable access to
/// the live data clones the data set once (copy-on-write). Undo and redo then
/// only swap `Arc`s, so they no longer allocate, while exact whole-data-set
/// snapshots keep composite commands correct.
#[derive(Clone, Debug, Default)]
pub struct DataStore(Arc<DataSet>);

impl DataStore {
    fn snapshot(&self) -> Arc<DataSet> {
        Arc::clone(&self.0)
    }

    fn from_snapshot(data: Arc<DataSet>) -> Self {
        Self(data)
    }

    /// An owned deep copy, for callers that need a `DataSet` (uploads,
    /// autosave snapshots) rather than the shared editor store.
    pub fn deep_clone(&self) -> DataSet {
        (*self.0).clone()
    }
}

impl From<DataSet> for DataStore {
    fn from(data: DataSet) -> Self {
        Self(Arc::new(data))
    }
}

impl Deref for DataStore {
    type Target = DataSet;

    fn deref(&self) -> &DataSet {
        &self.0
    }
}

impl DerefMut for DataStore {
    fn deref_mut(&mut self) -> &mut DataSet {
        Arc::make_mut(&mut self.0)
    }
}

#[derive(Clone, Debug, Default)]
pub struct Editor {
    pub data: DataStore,
    pub ids: IdGenerator,
    undo: Vec<UndoEntry>,
    redo: Vec<UndoEntry>,
    revision: u64,
    /// Parent-relation index, rebuilt lazily on the first lookup after a
    /// revision change. `RefCell` keeps the lookups on `&self`, like JOSM's
    /// referrer lists living inside the data set.
    relation_index: std::cell::RefCell<RelationIndexCache>,
}

/// One cached [`RelationIndex`] with the editor revision it describes.
#[derive(Clone, Debug, Default)]
struct RelationIndexCache {
    revision: u64,
    valid: bool,
    index: crate::relation_index::RelationIndex,
}

impl Editor {
    pub fn new(data: DataSet, ids: IdGenerator) -> Self {
        Self {
            data: DataStore::from(data),
            ids,
            undo: Vec::new(),
            redo: Vec::new(),
            revision: 0,
            relation_index: std::cell::RefCell::new(RelationIndexCache::default()),
        }
    }

    /// Monotonic counter bumped by every edit, undo and redo. Views cache
    /// derived geometry against it instead of re-reading the whole data set.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// The relations containing `primitive`, with the role it has there,
    /// ordered by relation id and role.
    ///
    /// The index is built on the first lookup after a revision change and
    /// then served from hash maps, so asking for the parents of every row of a
    /// table does not scan the relation set again.
    pub fn parents_of(
        &self,
        primitive: Primitive,
    ) -> Vec<crate::relation_index::ParentRelation> {
        self.ensure_relation_index();
        let cache = self.relation_index.borrow();
        cache.index.parents_of(primitive).to_vec()
    }

    /// The members of `relation`, with roles, ordered by id, role and kind.
    pub fn members_of(
        &self,
        relation: i64,
    ) -> Vec<crate::relation_index::RelationMember> {
        self.ensure_relation_index();
        let cache = self.relation_index.borrow();
        cache.index.members_of(relation).to_vec()
    }

    /// Rebuilds the parent-relation index when the data changed since it was
    /// built (edits, undo and redo all bump the revision).
    fn ensure_relation_index(&self) {
        let mut cache = self.relation_index.borrow_mut();
        if cache.valid && cache.revision == self.revision {
            return;
        }
        cache.index = crate::relation_index::RelationIndex::build(&self.data);
        cache.revision = self.revision;
        cache.valid = true;
    }

    pub fn from_data(data: DataSet) -> Self {
        let mut ids = IdGenerator::default();
        if let Some(id) = data.min_node_id() {
            ids.observe_node(id);
        }
        if let Some(id) = data.min_way_id() {
            ids.observe_way(id);
        }
        if let Some(id) = data.min_relation_id() {
            ids.observe_relation(id);
        }
        Self::new(data, ids)
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn undo_len(&self) -> usize {
        self.undo.len()
    }

    pub fn redo_len(&self) -> usize {
        self.redo.len()
    }

    /// The whole command history, oldest first; undone commands are marked
    /// and follow the current state.
    pub fn history(&self) -> Vec<HistoryEntry> {
        self.undo
            .iter()
            .map(|entry| HistoryEntry {
                label: entry.label.clone(),
                undone: false,
            })
            .chain(self.redo.iter().rev().map(|entry| HistoryEntry {
                label: entry.label.clone(),
                undone: true,
            }))
            .collect()
    }

    /// How many commands are currently applied (the position in the history).
    pub fn history_position(&self) -> usize {
        self.undo.len()
    }

    /// Undoes or redoes up to `position` (0 = before every command), like
    /// selecting an entry in JOSM's command stack dialog.
    pub fn go_to_history(&mut self, position: usize) -> usize {
        let target = position.min(self.undo.len() + self.redo.len());
        while self.undo.len() > target {
            self.undo();
        }
        while self.undo.len() < target {
            self.redo();
        }
        target
    }

    pub fn undo_label(&self) -> Option<&str> {
        self.undo.last().map(|entry| entry.label.as_str())
    }

    pub fn redo_label(&self) -> Option<&str> {
        self.redo.first().map(|entry| entry.label.as_str())
    }

    pub fn undo(&mut self) -> bool {
        let Some(entry) = self.undo.pop() else {
            return false;
        };
        self.data = DataStore::from_snapshot(entry.before.clone());
        self.redo.insert(0, entry);
        self.revision += 1;
        true
    }

    pub fn redo(&mut self) -> bool {
        if self.redo.is_empty() {
            return false;
        }
        let entry = self.redo.remove(0);
        self.data = DataStore::from_snapshot(entry.after.clone());
        self.undo.push(entry);
        self.revision += 1;
        true
    }

    /// Runs a non-failing mutation as one undoable command, with the same snapshot
    /// semantics as the edit commands. Used for bulk updates such as applying an upload's
    /// diffResult: undo restores the exact data set from before, redo the one after.
    pub fn apply_undoable(&mut self, label: impl Into<String>, mutate: impl FnOnce(&mut DataSet)) {
        let before = self.data.snapshot();
        mutate(&mut self.data);
        self.undo.push(UndoEntry {
            label: label.into(),
            before,
            after: self.data.snapshot(),
        });
        self.redo.clear();
        self.revision += 1;
    }

    /// Runs a mutation as one undoable command. A mutation that fails is rolled
    /// back to the snapshot, so a rejected validator fix changes nothing and
    /// adds no undo step.
    fn apply<T>(
        &mut self,
        label: &str,
        mutate: impl FnOnce(&mut DataSet, &mut IdGenerator) -> Result<T, EditError>,
    ) -> Result<T, EditError> {
        let before = self.data.snapshot();
        let result = match mutate(&mut self.data, &mut self.ids) {
            Ok(result) => result,
            Err(error) => {
                self.data = DataStore::from_snapshot(before);
                return Err(error);
            }
        };
        self.undo.push(UndoEntry {
            label: label.to_string(),
            before,
            after: self.data.snapshot(),
        });
        self.redo.clear();
        self.revision += 1;
        Ok(result)
    }

    pub fn require_node(&self, id: i64) -> Result<&Node, EditError> {
        match self.data.node(id) {
            Some(node) if !node.deleted => Ok(node),
            Some(_) => err(format!("node {id} is deleted")),
            None => err(format!("node {id} does not exist")),
        }
    }

    pub fn require_way(&self, id: i64) -> Result<&Way, EditError> {
        match self.data.way(id) {
            Some(way) if !way.deleted => Ok(way),
            Some(_) => err(format!("way {id} is deleted")),
            None => err(format!("way {id} does not exist")),
        }
    }

    pub fn add_node(&mut self, lat: f64, lon: f64) -> Result<i64, EditError> {
        self.apply("Add node", |data, ids| {
            let id = ids.new_node();
            let mut node = Node::new(id, lat, lon);
            node.modified = true;
            data.insert_node(node);
            Ok(id)
        })
    }

    pub fn add_node_with_tags(
        &mut self,
        lat: f64,
        lon: f64,
        tags: &Tags,
    ) -> Result<i64, EditError> {
        self.apply("Add node", |data, ids| {
            let id = ids.new_node();
            let mut node = Node::new(id, lat, lon);
            node.tags = tags.clone();
            node.modified = true;
            data.insert_node(node);
            Ok(id)
        })
    }

    /// Adds a way with the given node references (JOSM's `AddCommand` + `Way.setNodes`).
    pub fn add_way(&mut self, nodes: &[i64]) -> Result<i64, EditError> {
        self.apply("Add way", |data, ids| {
            for node in nodes {
                if data.node(*node).is_none() {
                    return err(format!("node {node} does not exist"));
                }
            }
            let id = ids.new_way();
            let mut way = Way::new(id);
            way.nodes = nodes.to_vec();
            way.modified = true;
            data.insert_way(way);
            Ok(id)
        })
    }

    pub fn add_relation(&mut self, members: &[Member], tags: &Tags) -> Result<i64, EditError> {
        self.apply("Add relation", |data, ids| {
            let id = ids.new_relation();
            let mut relation = Relation::new(id);
            relation.members = members.to_vec();
            relation.tags = tags.clone();
            relation.modified = true;
            data.insert_relation(relation);
            Ok(id)
        })
    }

    /// Applies a plugin map-mode event's ops as ONE undoable command on this
    /// (the active) data layer (ADR-032).
    ///
    /// Every op is checked inside the same command, so a bad one rolls the
    /// whole list back: no partial edit and no undo entry. Ops that only
    /// change the selection or show a message are not edits; an event with
    /// nothing else returns without adding an undo step. `add_way` entries
    /// that name the same new coordinate reuse one created node, so a guest
    /// can describe a closed ring.
    pub fn apply_map_mode_ops(
        &mut self,
        ops: &[MapModeOp],
    ) -> Result<MapModeEditReport, EditError> {
        use crate::plugin::{
            MAP_MODE_INSERT_TOLERANCE_METERS, MAX_MAP_MODE_MEMBERSHIP_OPS, MAX_MAP_MODE_OPS,
            MAX_MAP_MODE_REFS, MAX_MAP_MODE_REF_BYTES, MAX_MAP_MODE_ROLE_BYTES,
            MAX_MAP_MODE_WAY_NODES, MapModeWayNode, valid_wgs84, validate_guest_tags,
        };
        if ops.len() > MAX_MAP_MODE_OPS {
            return err(format!(
                "{} ops, over the {MAX_MAP_MODE_OPS} op limit",
                ops.len()
            ));
        }
        let membership_ops = ops
            .iter()
            .filter(|op| {
                matches!(
                    op,
                    MapModeOp::AddMember { .. }
                        | MapModeOp::RemoveMember { .. }
                        | MapModeOp::Delete { .. }
                )
            })
            .count();
        if membership_ops > MAX_MAP_MODE_MEMBERSHIP_OPS {
            return err(format!(
                "{membership_ops} membership/delete ops, over the \
                 {MAX_MAP_MODE_MEMBERSHIP_OPS} limit"
            ));
        }
        let edits = ops.iter().any(|op| {
            matches!(
                op,
                MapModeOp::AddNode { .. }
                    | MapModeOp::AddWay { .. }
                    | MapModeOp::InsertNode { .. }
                    | MapModeOp::SetTags { .. }
                    | MapModeOp::AddMember { .. }
                    | MapModeOp::RemoveMember { .. }
                    | MapModeOp::Delete { .. }
            )
        });
        let apply_all =
            |data: &mut DataSet, ids: &mut IdGenerator, report: &mut MapModeEditReport| {
                // Primitives an earlier op named with `as`, for later ops of
                // this same event (ABI v2.2/v2.4).
                let mut refs: BTreeMap<String, Primitive> = BTreeMap::new();
                for op in ops {
                    match op {
                        MapModeOp::AddNode {
                            lat,
                            lon,
                            tags,
                            as_ref,
                        } => {
                            if !valid_wgs84(*lat, *lon) {
                                return err(format!("invalid node coordinate {lat},{lon}"));
                            }
                            validate_guest_tags(tags).map_err(EditError)?;
                            let id = ids.new_node();
                            let mut node = Node::new(id, *lat, *lon);
                            node.tags = tags.clone();
                            node.modified = true;
                            data.insert_node(node);
                            report.nodes_added.push(id);
                            declare_map_mode_ref(&mut refs, as_ref, Primitive::Node(id))?;
                        }
                        MapModeOp::AddWay {
                            nodes,
                            tags,
                            select,
                            as_ref,
                        } => {
                            if nodes.is_empty() {
                                return err("an added way needs at least one node");
                            }
                            if nodes.len() > MAX_MAP_MODE_WAY_NODES {
                                return err(format!(
                                    "a way has {} nodes, over the {MAX_MAP_MODE_WAY_NODES} limit",
                                    nodes.len()
                                ));
                            }
                            validate_guest_tags(tags).map_err(EditError)?;
                            let mut references = Vec::with_capacity(nodes.len());
                            // New coordinate entries at the same position
                            // reuse one node, so [a, b, c, a] is a closed way.
                            let mut created: Vec<(f64, f64, i64)> = Vec::new();
                            for entry in nodes {
                                let id = match entry {
                                    MapModeWayNode::Id(id) => match data.node(*id) {
                                        Some(node) if !node.deleted => *id,
                                        Some(_) => {
                                            return err(format!("node {id} is deleted"));
                                        }
                                        None => {
                                            return err(format!("node {id} does not exist"));
                                        }
                                    },
                                    MapModeWayNode::New { lat, lon } => {
                                        if !valid_wgs84(*lat, *lon) {
                                            return err(format!(
                                                "invalid way node coordinate {lat},{lon}"
                                            ));
                                        }
                                        if let Some((_, _, id)) = created
                                            .iter()
                                            .find(|(entry_lat, entry_lon, _)| {
                                                entry_lat == lat && entry_lon == lon
                                            })
                                        {
                                            *id
                                        } else {
                                            let id = ids.new_node();
                                            let mut node = Node::new(id, *lat, *lon);
                                            node.modified = true;
                                            data.insert_node(node);
                                            created.push((*lat, *lon, id));
                                            report.nodes_added.push(id);
                                            id
                                        }
                                    }
                                    MapModeWayNode::Ref(name) => match refs.get(name) {
                                        Some(Primitive::Node(id)) => *id,
                                        Some(other) => {
                                            return err(format!(
                                                "add_way ref `{name}` names a {}, not a node",
                                                primitive_kind(*other)
                                            ));
                                        }
                                        None => {
                                            return err(format!(
                                                "add_way uses unknown ref `{name}`"
                                            ));
                                        }
                                    },
                                };
                                references.push(id);
                            }
                            let id = ids.new_way();
                            let mut way = Way::new(id);
                            way.nodes = references;
                            way.tags = tags.clone();
                            way.modified = true;
                            data.insert_way(way);
                            report.ways_added.push(id);
                            if *select {
                                report
                                    .selection
                                    .push(MapModeSelectionOp::Select(Primitive::Way(id)));
                            }
                            declare_map_mode_ref(&mut refs, as_ref, Primitive::Way(id))?;
                        }
                        MapModeOp::InsertNode {
                            way,
                            lat,
                            lon,
                            as_ref,
                        } => {
                            if !valid_wgs84(*lat, *lon) {
                                return err(format!("invalid insert_node coordinate {lat},{lon}"));
                            }
                            // Validate the ref name before touching the data, so
                            // a bad name never leaves a half-applied event.
                            if let Some(name) = as_ref {
                                if name.is_empty()
                                    || name.len() > MAX_MAP_MODE_REF_BYTES
                                    || name.chars().any(char::is_control)
                                {
                                    return err(format!("invalid insert_node ref `{name}`"));
                                }
                                if refs.contains_key(name) {
                                    return err(format!(
                                        "insert_node ref `{name}` is declared twice"
                                    ));
                                }
                                if refs.len() >= MAX_MAP_MODE_REFS {
                                    return err(format!(
                                        "more than {MAX_MAP_MODE_REFS} insert_node refs"
                                    ));
                                }
                            }
                            let nodes = match data.way(*way).filter(|target| !target.deleted) {
                                Some(target) => target.nodes.clone(),
                                None => {
                                    return err(format!(
                                        "insert_node names way {way}, which does not exist"
                                    ));
                                }
                            };
                            if nodes.len() < 2 {
                                return err(format!("way {way} has no segment to insert into"));
                            }
                            let mut best: Option<(f64, usize, (f64, f64))> = None;
                            for (segment, pair) in nodes.windows(2).enumerate() {
                                let (Some(a), Some(b)) =
                                    (data.node(pair[0]), data.node(pair[1]))
                                else {
                                    continue;
                                };
                                let (point, distance) = closest_on_segment_m(
                                    (a.lat, a.lon),
                                    (b.lat, b.lon),
                                    (*lat, *lon),
                                );
                                if best.is_none_or(|(best, _, _)| distance < best) {
                                    best = Some((distance, segment, point));
                                }
                            }
                            let Some((distance, segment, (snap_lat, snap_lon))) = best else {
                                return err(format!("way {way} has no usable segment"));
                            };
                            if distance > MAP_MODE_INSERT_TOLERANCE_METERS {
                                return err(format!(
                                    "insert_node is {distance:.1} m from way {way}, over the \
                                     {MAP_MODE_INSERT_TOLERANCE_METERS} m tolerance"
                                ));
                            }
                            let id = ids.new_node();
                            let mut node = Node::new(id, snap_lat, snap_lon);
                            node.modified = true;
                            data.insert_node(node);
                            if let Some(target) = data.way_mut(*way) {
                                target.nodes.insert(segment + 1, id);
                                target.modified = true;
                            }
                            report.nodes_added.push(id);
                            report.ways_changed.push(*way);
                            declare_map_mode_ref(&mut refs, as_ref, Primitive::Node(id))?;
                        }
                        MapModeOp::SetTags { primitive, tags } => {
                            validate_guest_tags(tags).map_err(EditError)?;
                            let target = match primitive {
                                Primitive::Node(id) => data
                                    .node_mut(*id)
                                    .filter(|node| !node.deleted)
                                    .map(|node| (&mut node.tags, &mut node.modified)),
                                Primitive::Way(id) => data
                                    .way_mut(*id)
                                    .filter(|way| !way.deleted)
                                    .map(|way| (&mut way.tags, &mut way.modified)),
                                Primitive::Relation(id) => data
                                    .relation_mut(*id)
                                    .filter(|relation| !relation.deleted)
                                    .map(|relation| (&mut relation.tags, &mut relation.modified)),
                            };
                            let Some((target_tags, modified)) = target else {
                                return err(format!(
                                    "primitive {} does not exist or is deleted",
                                    primitive.id()
                                ));
                            };
                            for (key, value) in tags.iter() {
                                target_tags.put(key, value);
                            }
                            *modified = true;
                            report.tags_changed.push(*primitive);
                        }
                        MapModeOp::AddMember {
                            relation,
                            kind,
                            id,
                            role,
                        } => {
                            if role.len() > MAX_MAP_MODE_ROLE_BYTES {
                                return err(format!(
                                    "role is {} bytes, over the {MAX_MAP_MODE_ROLE_BYTES} limit",
                                    role.len()
                                ));
                            }
                            let member = resolve_map_mode_id(&refs, kind, id)?;
                            if !primitive_is_live(data, member) {
                                return err(format!(
                                    "{kind} {} does not exist or is deleted",
                                    member.id()
                                ));
                            }
                            let Some(target) = data.relation_mut(*relation) else {
                                return err(format!("relation {relation} does not exist"));
                            };
                            if target.deleted {
                                return err(format!("relation {relation} is deleted"));
                            }
                            if target.members.iter().any(|existing| {
                                existing.kind == *kind
                                    && existing.id == member.id()
                                    && existing.role == *role
                            }) {
                                return err(format!(
                                    "relation {relation} already has {kind} {} with role \
                                     {role:?}",
                                    member.id()
                                ));
                            }
                            target.members.push(Member {
                                kind: kind.clone(),
                                id: member.id(),
                                role: role.clone(),
                            });
                            target.modified = true;
                            report.members_changed.push(*relation);
                        }
                        MapModeOp::RemoveMember {
                            relation,
                            kind,
                            id,
                            role,
                        } => {
                            if role.len() > MAX_MAP_MODE_ROLE_BYTES {
                                return err(format!(
                                    "role is {} bytes, over the {MAX_MAP_MODE_ROLE_BYTES} limit",
                                    role.len()
                                ));
                            }
                            let member = resolve_map_mode_id(&refs, kind, id)?;
                            let Some(target) = data.relation_mut(*relation) else {
                                return err(format!("relation {relation} does not exist"));
                            };
                            if target.deleted {
                                return err(format!("relation {relation} is deleted"));
                            }
                            let Some(index) = target.members.iter().position(|existing| {
                                existing.kind == *kind
                                    && existing.id == member.id()
                                    && existing.role == *role
                            }) else {
                                return err(format!(
                                    "relation {relation} has no {kind} {} with role {role:?}",
                                    member.id()
                                ));
                            };
                            target.members.remove(index);
                            target.modified = true;
                            report.members_changed.push(*relation);
                        }
                        MapModeOp::Delete { kind, id } => {
                            let primitive = resolve_map_mode_id(&refs, kind, id)?;
                            if !primitive_is_live(data, primitive) {
                                return err(format!(
                                    "{kind} {} does not exist or is already deleted",
                                    primitive.id()
                                ));
                            }
                            mark_deleted(data, primitive);
                            report.deleted.push(primitive);
                        }
                        MapModeOp::Select { primitive } => {
                            report.selection.push(MapModeSelectionOp::Select(*primitive));
                        }
                        MapModeOp::ClearSelection => {
                            report.selection.push(MapModeSelectionOp::Clear);
                        }
                        MapModeOp::Message { text } => report.messages.push(text.clone()),
                    }
                }
                // A delete must leave no live way or relation pointing at
                // the deleted primitive. Checking the final state (not the
                // order) lets the same op list remove the references or
                // delete the referrers first.
                for primitive in &report.deleted {
                    let id = primitive.id();
                    let kind = primitive_kind(*primitive);
                    if matches!(primitive, Primitive::Node(_))
                        && let Some(way) = data
                            .ways
                            .values()
                            .find(|way| !way.deleted && way.nodes.contains(&id))
                    {
                        return err(format!("{kind} {id} is still referenced by way {}", way.id));
                    }
                    if let Some(relation) = data.relations.values().find(|relation| {
                        !relation.deleted
                            && relation
                                .members
                                .iter()
                                .any(|member| member.kind == kind && member.id == id)
                    }) {
                        return err(format!(
                            "{kind} {id} is still referenced by relation {}",
                            relation.id
                        ));
                    }
                }
                Ok(())
            };
        if !edits {
            let mut report = MapModeEditReport::default();
            apply_all(&mut self.data, &mut self.ids, &mut report)?;
            return Ok(report);
        }
        self.apply("Plugin map mode", |data, ids| {
            let mut report = MapModeEditReport::default();
            apply_all(data, ids, &mut report)?;
            Ok(report)
        })
    }

    /// Adds members to a relation at `index` (end when `None`), as one undoable
    /// command (JOSM `RelationMemberAddCommand`).
    pub fn add_relation_members(
        &mut self,
        relation: i64,
        members: &[Member],
        index: Option<usize>,
    ) -> Result<(), EditError> {
        self.add_relation_members_with(relation, members, index, true)
    }

    /// Adds members to a relation even when their primitives are not in the
    /// data set, as one undoable command. JOSM allows assembling a relation
    /// from incomplete members; the editor marks them as missing.
    pub fn add_relation_member_refs(
        &mut self,
        relation: i64,
        members: &[Member],
        index: Option<usize>,
    ) -> Result<(), EditError> {
        self.add_relation_members_with(relation, members, index, false)
    }

    fn add_relation_members_with(
        &mut self,
        relation: i64,
        members: &[Member],
        index: Option<usize>,
        require_existing: bool,
    ) -> Result<(), EditError> {
        self.apply("Add relation member", |data, _| {
            for member in members {
                if !matches!(member.kind.as_str(), "node" | "way" | "relation") {
                    return err(format!("unknown member type '{}'", member.kind));
                }
                if !require_existing {
                    continue;
                }
                let exists = match member.kind.as_str() {
                    "node" => data.node(member.id).is_some_and(|node| !node.deleted),
                    "way" => data.way(member.id).is_some_and(|way| !way.deleted),
                    _ => data
                        .relation(member.id)
                        .is_some_and(|relation| !relation.deleted),
                };
                if !exists {
                    return err(format!("{} {} does not exist", member.kind, member.id));
                }
            }
            let Some(target) = data.relation_mut(relation) else {
                return err(format!("relation {relation} does not exist"));
            };
            if target.deleted {
                return err(format!("relation {relation} is deleted"));
            }
            let at = index.unwrap_or(target.members.len());
            if at > target.members.len() {
                return err(format!(
                    "member index {at} is past the end of relation {relation}"
                ));
            }
            target.members.splice(at..at, members.iter().cloned());
            target.modified = true;
            Ok(())
        })
    }

    /// Removes relation members by index, as one undoable command (JOSM
    /// `RelationMemberDeleteCommand`).
    pub fn remove_relation_members(
        &mut self,
        relation: i64,
        indices: &[usize],
    ) -> Result<(), EditError> {
        self.apply("Delete relation member", |data, _| {
            let Some(target) = data.relation_mut(relation) else {
                return err(format!("relation {relation} does not exist"));
            };
            if target.deleted {
                return err(format!("relation {relation} is deleted"));
            }
            let mut sorted: Vec<usize> = indices.to_vec();
            sorted.sort_unstable();
            sorted.dedup();
            if sorted.is_empty() {
                return err("no members to remove");
            }
            if let Some(last) = sorted.last()
                && *last >= target.members.len()
            {
                return err(format!(
                    "member index {last} is past the end of relation {relation}"
                ));
            }
            for index in sorted.into_iter().rev() {
                target.members.remove(index);
            }
            target.modified = true;
            Ok(())
        })
    }

    /// Moves one relation member, as one undoable command (JOSM
    /// `RelationMemberMoveCommand`).
    pub fn move_relation_member(
        &mut self,
        relation: i64,
        from: usize,
        to: usize,
    ) -> Result<(), EditError> {
        self.apply("Move relation member", |data, _| {
            let Some(target) = data.relation_mut(relation) else {
                return err(format!("relation {relation} does not exist"));
            };
            if target.deleted {
                return err(format!("relation {relation} is deleted"));
            }
            if from >= target.members.len() || to >= target.members.len() {
                return err(format!(
                    "member index is past the end of relation {relation}"
                ));
            }
            if from != to {
                let member = target.members.remove(from);
                target.members.insert(to, member);
                target.modified = true;
            }
            Ok(())
        })
    }

    /// Changes the role of one relation member (JOSM
    /// `RelationMemberRoleChangeCommand`).
    pub fn set_relation_member_role(
        &mut self,
        relation: i64,
        index: usize,
        role: &str,
    ) -> Result<(), EditError> {
        self.apply("Change relation member role", |data, _| {
            let Some(target) = data.relation_mut(relation) else {
                return err(format!("relation {relation} does not exist"));
            };
            if target.deleted {
                return err(format!("relation {relation} is deleted"));
            }
            let Some(member) = target.members.get_mut(index) else {
                return err(format!(
                    "member index {index} is past the end of relation {relation}"
                ));
            };
            if member.role != role {
                member.role = role.to_owned();
                target.modified = true;
            }
            Ok(())
        })
    }

    /// Changes the type of one relation member, keeping its id, role and
    /// position, as one undoable command (JOSM
    /// `RelationMemberTypeChangeCommand`).
    pub fn set_relation_member_type(
        &mut self,
        relation: i64,
        index: usize,
        kind: &str,
    ) -> Result<(), EditError> {
        self.apply("Change relation member type", |data, _| {
            if !matches!(kind, "node" | "way" | "relation") {
                return err(format!("unknown member type '{kind}'"));
            }
            let Some(target) = data.relation_mut(relation) else {
                return err(format!("relation {relation} does not exist"));
            };
            if target.deleted {
                return err(format!("relation {relation} is deleted"));
            }
            let Some(member) = target.members.get_mut(index) else {
                return err(format!(
                    "member index {index} is past the end of relation {relation}"
                ));
            };
            if member.kind != kind {
                member.kind = kind.to_owned();
                target.modified = true;
            }
            Ok(())
        })
    }

    /// Reorders a relation's members to `order`, a permutation of the current
    /// indices, as one undoable command (JOSM `RelationMemberSortCommand`).
    pub fn reorder_relation_members(
        &mut self,
        relation: i64,
        order: &[usize],
    ) -> Result<(), EditError> {
        self.apply("Sort relation members", |data, _| {
            let Some(target) = data.relation_mut(relation) else {
                return err(format!("relation {relation} does not exist"));
            };
            if target.deleted {
                return err(format!("relation {relation} is deleted"));
            }
            if order.len() != target.members.len() {
                return err(format!(
                    "order has {} entries for {} members",
                    order.len(),
                    target.members.len()
                ));
            }
            let mut seen = vec![false; order.len()];
            for &index in order {
                if index >= order.len() || seen[index] {
                    return err("order is not a permutation of the member indices");
                }
                seen[index] = true;
            }
            let reordered: Vec<Member> =
                order.iter().map(|&index| target.members[index].clone()).collect();
            target.members = reordered;
            target.modified = true;
            Ok(())
        })
    }

    pub fn move_node(&mut self, id: i64, lat: f64, lon: f64) -> Result<(), EditError> {
        self.apply("Move node", |data, _| {
            let Some(node) = data.node_mut(id) else {
                return err(format!("node {id} does not exist"));
            };
            if node.deleted {
                return err(format!("node {id} is deleted"));
            }
            node.lat = lat;
            node.lon = lon;
            node.modified = true;
            Ok(())
        })
    }

    /// JOSM's `MoveCommand` for a collection of nodes: moves every listed node
    /// as one undoable command.
    pub fn move_nodes(&mut self, moves: &[(i64, f64, f64)]) -> Result<(), EditError> {
        self.apply("Move nodes", |data, _| {
            if moves.is_empty() {
                return err("no nodes to move");
            }
            for (id, _, _) in moves {
                match data.node(*id) {
                    Some(node) if !node.deleted => {}
                    Some(_) => return err(format!("node {id} is deleted")),
                    None => return err(format!("node {id} does not exist")),
                }
            }
            for (id, lat, lon) in moves {
                let node = data.node_mut(*id).expect("nodes checked above");
                node.lat = *lat;
                node.lon = *lon;
                node.modified = true;
            }
            Ok(())
        })
    }

    pub fn set_tag(
        &mut self,
        primitive: Primitive,
        key: &str,
        value: Option<&str>,
    ) -> Result<(), EditError> {
        self.apply("Change tags", |data, _| {
            let tags = match primitive {
                Primitive::Node(id) => data
                    .node_mut(id)
                    .filter(|node| !node.deleted)
                    .map(|node| (&mut node.tags, &mut node.modified)),
                Primitive::Way(id) => data
                    .way_mut(id)
                    .filter(|way| !way.deleted)
                    .map(|way| (&mut way.tags, &mut way.modified)),
                Primitive::Relation(id) => data
                    .relation_mut(id)
                    .filter(|relation| !relation.deleted)
                    .map(|relation| (&mut relation.tags, &mut relation.modified)),
            };
            let Some((tags, modified)) = tags else {
                return err(format!(
                    "primitive {} does not exist or is deleted",
                    primitive.id()
                ));
            };
            match value {
                Some(value) => tags.put(key, value),
                None => {
                    tags.remove(key);
                }
            }
            *modified = true;
            Ok(())
        })
    }

    /// Applies several tags as one undoable command (a tagging preset). Every
    /// tag is set; existing keys keep their position and other tags stay.
    pub fn set_tags(&mut self, primitive: Primitive, tags: &Tags) -> Result<(), EditError> {
        self.set_tags_many(&[primitive], tags)
    }

    /// Sets one tag on several primitives as one undoable command, like JOSM's
    /// `ChangePropertyCommand` over a whole selection.
    pub fn set_tag_many(
        &mut self,
        primitives: &[Primitive],
        key: &str,
        value: Option<&str>,
    ) -> Result<(), EditError> {
        if primitives.is_empty() {
            return err("no primitives selected");
        }
        self.apply("Change tags", |data, _| {
            for primitive in primitives {
                let target = match primitive {
                    Primitive::Node(id) => data
                        .node_mut(*id)
                        .filter(|node| !node.deleted)
                        .map(|node| (&mut node.tags, &mut node.modified)),
                    Primitive::Way(id) => data
                        .way_mut(*id)
                        .filter(|way| !way.deleted)
                        .map(|way| (&mut way.tags, &mut way.modified)),
                    Primitive::Relation(id) => data
                        .relation_mut(*id)
                        .filter(|relation| !relation.deleted)
                        .map(|relation| (&mut relation.tags, &mut relation.modified)),
                };
                let Some((target_tags, modified)) = target else {
                    return err(format!(
                        "primitive {} does not exist or is deleted",
                        primitive.id()
                    ));
                };
                match value {
                    Some(value) => target_tags.put(key, value),
                    None => {
                        target_tags.remove(key);
                    }
                }
                *modified = true;
            }
            Ok(())
        })
    }

    /// Applies several tags to several primitives as one undoable command.
    pub fn set_tags_many(
        &mut self,
        primitives: &[Primitive],
        tags: &Tags,
    ) -> Result<(), EditError> {
        self.apply_tags("Apply preset", primitives, tags)
    }

    /// JOSM's `PasteTagsAction`: applies the clipboard's shared tags to the
    /// selection as one undoable command.
    pub fn paste_tags(&mut self, primitives: &[Primitive], tags: &Tags) -> Result<(), EditError> {
        self.apply_tags("Paste tags", primitives, tags)
    }

    /// Applies `tags` and removes the `remove` keys on several primitives as
    /// one undoable command (a preset with checked and unchecked fields).
    pub fn change_tags_many(
        &mut self,
        primitives: &[Primitive],
        tags: &Tags,
        remove: &[String],
    ) -> Result<(), EditError> {
        if primitives.is_empty() {
            return err("no primitives selected");
        }
        if tags.is_empty() && remove.is_empty() {
            return err("there are no tag changes to apply");
        }
        // JOSM's ChangePropertyCommand only carries the objects that really
        // change; when a tag already has the target value nothing is marked
        // modified and no undo step is created.
        let needs_change = |target: &crate::model::Tags| {
            tags.iter()
                .any(|(key, value)| target.get(key) != Some(value))
                || remove.iter().any(|key| target.contains_key(key))
        };
        let any_change = primitives.iter().any(|primitive| match primitive {
            Primitive::Node(id) => self
                .data
                .node(*id)
                .filter(|node| !node.deleted)
                .is_some_and(|node| needs_change(&node.tags)),
            Primitive::Way(id) => self
                .data
                .way(*id)
                .filter(|way| !way.deleted)
                .is_some_and(|way| needs_change(&way.tags)),
            Primitive::Relation(id) => self
                .data
                .relation(*id)
                .filter(|relation| !relation.deleted)
                .is_some_and(|relation| needs_change(&relation.tags)),
        });
        if !any_change {
            return Ok(());
        }
        self.apply("Apply preset", |data, _| {
            for primitive in primitives {
                let target = match primitive {
                    Primitive::Node(id) => data
                        .node_mut(*id)
                        .filter(|node| !node.deleted)
                        .map(|node| (&mut node.tags, &mut node.modified)),
                    Primitive::Way(id) => data
                        .way_mut(*id)
                        .filter(|way| !way.deleted)
                        .map(|way| (&mut way.tags, &mut way.modified)),
                    Primitive::Relation(id) => data
                        .relation_mut(*id)
                        .filter(|relation| !relation.deleted)
                        .map(|relation| (&mut relation.tags, &mut relation.modified)),
                };
                let Some((target_tags, modified)) = target else {
                    return err(format!(
                        "primitive {} does not exist or is deleted",
                        primitive.id()
                    ));
                };
                let mut changed = false;
                for (key, value) in tags.iter() {
                    if target_tags.get(key) != Some(value) {
                        target_tags.put(key, value);
                        changed = true;
                    }
                }
                for key in remove {
                    if target_tags.contains_key(key) {
                        target_tags.remove(key);
                        changed = true;
                    }
                }
                if changed {
                    *modified = true;
                }
            }
            Ok(())
        })
    }

    fn apply_tags(
        &mut self,
        command: &str,
        primitives: &[Primitive],
        tags: &Tags,
    ) -> Result<(), EditError> {
        self.apply(command, |data, _| {
            if tags.is_empty() {
                return err("there are no tags to apply");
            }
            if primitives.is_empty() {
                return err("no primitives selected");
            }
            for primitive in primitives {
                let target = match primitive {
                    Primitive::Node(id) => data
                        .node_mut(*id)
                        .filter(|node| !node.deleted)
                        .map(|node| (&mut node.tags, &mut node.modified)),
                    Primitive::Way(id) => data
                        .way_mut(*id)
                        .filter(|way| !way.deleted)
                        .map(|way| (&mut way.tags, &mut way.modified)),
                    Primitive::Relation(id) => data
                        .relation_mut(*id)
                        .filter(|relation| !relation.deleted)
                        .map(|relation| (&mut relation.tags, &mut relation.modified)),
                };
                let Some((target_tags, modified)) = target else {
                    return err(format!(
                        "primitive {} does not exist or is deleted",
                        primitive.id()
                    ));
                };
                for (key, value) in tags.iter() {
                    target_tags.put(key, value);
                }
                *modified = true;
            }
            Ok(())
        })
    }

    /// Creates a parallel copy of a way, offset by a geographic delta (JOSM
    /// `ParallelWayAction`). Nodes are cloned with their tags; a closed way
    /// stays closed. Returns the new way id.
    pub fn parallel_way(&mut self, way: i64, dlat: f64, dlon: f64) -> Result<i64, EditError> {
        self.apply("Parallel way", |data, ids| {
            if dlat == 0.0 && dlon == 0.0 {
                return err("the parallel way has no offset");
            }
            let Some(original) = data.way(way) else {
                return err(format!("way {way} does not exist"));
            };
            if original.deleted {
                return err(format!("way {way} is deleted"));
            }
            let nodes = original.nodes.clone();
            let tags = original.tags.clone();
            let mut mapping: Vec<(i64, i64)> = Vec::new();
            let mut new_nodes: Vec<i64> = Vec::new();
            for node in &nodes {
                if let Some((_, mapped)) = mapping.iter().find(|(old, _)| old == node) {
                    new_nodes.push(*mapped);
                    continue;
                }
                let Some(source) = data.node(*node) else {
                    return err(format!("node {node} does not exist"));
                };
                let id = ids.new_node();
                let mut clone = Node::new(id, source.lat + dlat, source.lon + dlon);
                clone.tags = source.tags.clone();
                clone.modified = true;
                data.insert_node(clone);
                mapping.push((*node, id));
                new_nodes.push(id);
            }
            let id = ids.new_way();
            let mut parallel = Way::new(id);
            parallel.nodes = new_nodes;
            parallel.tags = tags;
            parallel.modified = true;
            data.insert_way(parallel);
            Ok(id)
        })
    }

    /// Aligns the given nodes on the line through the two most distant ones
    /// (JOSM `AlignInLineAction`, the only-nodes case). Returns the number of
    /// nodes moved, as one undoable command.
    pub fn align_in_line(&mut self, nodes: &[i64]) -> Result<usize, EditError> {
        let mut unique: Vec<i64> = Vec::new();
        for node in nodes {
            if !unique.contains(node) {
                unique.push(*node);
            }
        }
        if unique.len() < 3 {
            return err("select at least three nodes to align");
        }
        self.apply("Align nodes in line", |data, _| {
            let mut points: Vec<(i64, f64, f64)> = Vec::new();
            for node in &unique {
                let Some(target) = data.node(*node) else {
                    return err(format!("node {node} does not exist"));
                };
                if target.deleted {
                    return err(format!("node {node} is deleted"));
                }
                points.push((*node, target.lat, target.lon));
            }
            // JOSM projects in EastNorth (EPSG:3857), not in lat/lon degrees.
            let projected: Vec<(i64, f64, f64)> = points
                .iter()
                .map(|(id, lat, lon)| {
                    let (east, north) = east_north(*lat, *lon);
                    (*id, east, north)
                })
                .collect();
            let (mut a, mut b, mut best) = (projected[0], projected[1], -1.0);
            for i in 0..projected.len() {
                for j in i + 1..projected.len() {
                    let distance = (projected[i].1 - projected[j].1).powi(2)
                        + (projected[i].2 - projected[j].2).powi(2);
                    if distance > best {
                        best = distance;
                        a = projected[i];
                        b = projected[j];
                    }
                }
            }
            if best <= 0.0 {
                return err("the selected nodes are all at the same position");
            }
            let (ax, ay) = (a.1, a.2);
            let (bx, by) = (b.1, b.2);
            let (dx, dy) = (bx - ax, by - ay);
            let len_sq = dx * dx + dy * dy;
            let mut moved = 0;
            for (id, east, north) in &projected {
                let t = ((east - ax) * dx + (north - ay) * dy) / len_sq;
                let (new_east, new_north) = (ax + t * dx, ay + t * dy);
                let (new_lat, new_lon) = lat_lon(new_east, new_north);
                if (new_lat - points.iter().find(|(p, _, _)| p == id).unwrap().1).abs() > 1e-12
                    || (new_lon - points.iter().find(|(p, _, _)| p == id).unwrap().2).abs() > 1e-12
                {
                    let target = data.node_mut(*id).expect("nodes checked above");
                    target.lat = new_lat;
                    target.lon = new_lon;
                    target.modified = true;
                    moved += 1;
                }
            }
            Ok(moved)
        })
    }

    /// Arranges the given nodes on a circle (JOSM `AlignInCircleAction`,
    /// nodes-only case): the center is the least-squares circle center of the
    /// nodes, every node keeps its angle and takes the mean radius.
    pub fn align_in_circle(&mut self, nodes: &[i64]) -> Result<usize, EditError> {
        let mut unique: Vec<i64> = Vec::new();
        for node in nodes {
            if !unique.contains(node) {
                unique.push(*node);
            }
        }
        if unique.len() < 3 {
            return err("select at least three nodes to align");
        }
        self.apply("Align nodes in circle", |data, _| {
            let mut points: Vec<(i64, f64, f64)> = Vec::new();
            for node in &unique {
                let Some(target) = data.node(*node) else {
                    return err(format!("node {node} does not exist"));
                };
                if target.deleted {
                    return err(format!("node {node} is deleted"));
                }
                points.push((*node, target.lat, target.lon));
            }
            let projected: Vec<(i64, f64, f64)> = points
                .iter()
                .map(|(id, lat, lon)| {
                    let (east, north) = east_north(*lat, *lon);
                    (*id, east, north)
                })
                .collect();
            // JOSM Geometry.getCenter: least-squares intersection of the edge bisectors.
            let Some((center_east, center_north)) = circle_center(&projected) else {
                return err("cannot determine center of circle for this geometry");
            };
            let count = projected.len() as f64;
            let radius = projected
                .iter()
                .map(|(_, east, north)| {
                    ((east - center_east).powi(2) + (north - center_north).powi(2)).sqrt()
                })
                .sum::<f64>()
                / count;
            let mut moved = 0;
            for (id, east, north) in &projected {
                let angle = (north - center_north).atan2(east - center_east);
                let (new_east, new_north) = (
                    center_east + radius * angle.cos(),
                    center_north + radius * angle.sin(),
                );
                let (new_lat, new_lon) = lat_lon(new_east, new_north);
                let original = points.iter().find(|(p, _, _)| p == id).unwrap();
                if (new_lat - original.1).abs() > 1e-12 || (new_lon - original.2).abs() > 1e-12 {
                    let target = data.node_mut(*id).expect("nodes checked above");
                    target.lat = new_lat;
                    target.lon = new_lon;
                    target.modified = true;
                    moved += 1;
                }
            }
            Ok(moved)
        })
    }

    /// Creates a circle through two or three selected nodes (JOSM
    /// `CreateCircleAction`): the nodes stay where they are and new nodes fill
    /// the arcs evenly. With `replace_way` the way's node list is replaced,
    /// otherwise a new closed way is created. Returns the way id.
    pub fn create_circle(
        &mut self,
        nodes: &[i64],
        replace_way: Option<i64>,
    ) -> Result<i64, EditError> {
        self.apply("Create circle", |data, ids| {
            let mut unique: Vec<i64> = Vec::new();
            for node in nodes {
                if !unique.contains(node) {
                    unique.push(*node);
                }
            }
            if unique.len() < 2 || unique.len() > 3 {
                return err("select exactly two or three nodes (or one way with them)");
            }
            // id, lat, lon, east, north
            let mut points: Vec<(i64, f64, f64, f64, f64)> = Vec::new();
            for node in &unique {
                let Some(target) = data.node(*node) else {
                    return err(format!("node {node} does not exist"));
                };
                if target.deleted {
                    return err(format!("node {node} is deleted"));
                }
                let (east, north) = east_north(target.lat, target.lon);
                points.push((*node, target.lat, target.lon, east, north));
            }
            let (center_east, center_north) = if points.len() == 2 {
                (
                    (points[0].3 + points[1].3) / 2.0,
                    (points[0].4 + points[1].4) / 2.0,
                )
            } else {
                let projected: Vec<(i64, f64, f64)> = points
                    .iter()
                    .map(|(id, _, _, east, north)| (*id, *east, *north))
                    .collect();
                match circle_center(&projected) {
                    Some(center) => center,
                    None => return err("the three nodes are on one line"),
                }
            };
            let radius = ((points[0].3 - center_east).powi(2)
                + (points[0].4 - center_north).powi(2))
            .sqrt();
            if radius <= 0.0 {
                return err("the nodes are all at the same position");
            }
            let (center_lat, center_lon) = lat_lon(center_east, center_north);
            let radius_in_meters = haversine_m((points[0].1, points[0].2), (center_lat, center_lon));
            let mut number_of_nodes = (6.0 * radius_in_meters.sqrt()).ceil() as usize;
            if !number_of_nodes.is_multiple_of(2) {
                number_of_nodes += 1;
            }
            number_of_nodes = number_of_nodes.max(6);

            // JOSM sorts the nodes by their standard math angle around the center.
            let mut angles: Vec<(f64, i64)> = points
                .iter()
                .map(|(id, _, _, east, north)| {
                    ((north - center_north).atan2(east - center_east), *id)
                })
                .collect();
            angles.sort_by(|a, b| a.0.total_cmp(&b.0));

            let mut widths = Vec::with_capacity(angles.len());
            for index in 0..angles.len() {
                let mut width = angles[(index + 1) % angles.len()].0 - angles[index].0;
                if width < 0.0 {
                    width += std::f64::consts::TAU;
                }
                widths.push(width);
            }
            let extra = number_of_nodes.saturating_sub(angles.len());
            let counts = distribute_circle_nodes(&widths, extra);

            let mut way_nodes: Vec<i64> = Vec::new();
            for (index, (angle, id)) in angles.iter().enumerate() {
                way_nodes.push(*id);
                let delta = widths[index];
                for step in 0..counts[index] {
                    let alpha = angle + (step + 1) as f64 * delta / (counts[index] + 1) as f64;
                    let (x, y) = (
                        center_east + radius * alpha.cos(),
                        center_north + radius * alpha.sin(),
                    );
                    let (lat, lon) = lat_lon(x, y);
                    let id = ids.new_node();
                    let mut node = Node::new(id, lat, lon);
                    node.modified = true;
                    data.insert_node(node);
                    way_nodes.push(id);
                }
            }
            let first = way_nodes[0];
            way_nodes.push(first);

            // JOSM orders the ring by traffic hand (right-hand traffic here) or by the
            // replaced way's direction.
            let ring: Vec<(f64, f64)> = way_nodes
                .iter()
                .filter_map(|id| data.node(*id).map(|node| (node.lat, node.lon)))
                .collect();
            let reverse = match replace_way {
                Some(way) => match data.way(way) {
                    Some(way) if !way.deleted && way.nodes.len() >= 3 => {
                        let mut way_nodes = way.nodes.clone();
                        if !way.is_closed() {
                            way_nodes.push(way_nodes[0]);
                        }
                        let way_ring: Vec<(f64, f64)> = way_nodes
                            .iter()
                            .filter_map(|id| data.node(*id).map(|node| (node.lat, node.lon)))
                            .collect();
                        is_clockwise(&way_ring) != is_clockwise(&ring)
                    }
                    _ => is_clockwise(&ring),
                },
                None => is_clockwise(&ring),
            };
            if reverse {
                way_nodes.reverse();
            }

            match replace_way {
                Some(way) => {
                    let Some(target) = data.way_mut(way) else {
                        return err(format!("way {way} does not exist"));
                    };
                    if target.deleted {
                        return err(format!("way {way} is deleted"));
                    }
                    target.nodes = way_nodes;
                    target.modified = true;
                    Ok(way)
                }
                None => {
                    let id = ids.new_way();
                    let mut way = Way::new(id);
                    way.nodes = way_nodes;
                    way.modified = true;
                    data.insert_way(way);
                    Ok(id)
                }
            }
        })
    }

    /// JOSM `OrthogonalizeAction.orthogonalize(selection)`: squares up the
    /// selected ways (all of their nodes) and honours up to two selected nodes
    /// as a fixed direction, or moves a single selected node to its right-angle
    /// position; more than two nodes without ways are treated as one ring.
    /// Returns the number of moved nodes as one undoable command.
    pub fn orthogonalize(&mut self, ways: &[i64], nodes: &[i64]) -> Result<usize, EditError> {
        self.apply("Orthogonalize", |data, _| {
            let mut way_lists: Vec<Vec<i64>> = Vec::new();
            for &way in ways {
                let Some(target) = data.way(way) else {
                    return err(format!("way {way} does not exist"));
                };
                if target.deleted {
                    return err(format!("way {way} is deleted"));
                }
                if !target.nodes.is_empty() && !way_lists.contains(&target.nodes) {
                    way_lists.push(target.nodes.clone());
                }
            }
            let mut node_ids: Vec<i64> = Vec::new();
            for &node in nodes {
                let Some(target) = data.node(node) else {
                    return err(format!("node {node} does not exist"));
                };
                if target.deleted {
                    return err(format!("node {node} is deleted"));
                }
                if !node_ids.contains(&node) {
                    node_ids.push(node);
                }
            }

            // Local index space: every node the ways use plus the selected ones.
            let mut ids: Vec<i64> = Vec::new();
            for way in &way_lists {
                for &node in way {
                    if !ids.contains(&node) {
                        ids.push(node);
                    }
                }
            }
            for &node in &node_ids {
                if !ids.contains(&node) {
                    ids.push(node);
                }
            }
            let mut points: Vec<(f64, f64)> = Vec::with_capacity(ids.len());
            for &id in &ids {
                let Some(target) = data.node(id) else {
                    return err(format!("node {id} does not exist"));
                };
                points.push(east_north(target.lat, target.lon));
            }
            let index = |id: i64| ids.iter().position(|x| *x == id).expect("listed");
            let way_indices: Vec<Vec<usize>> = way_lists
                .iter()
                .map(|way| way.iter().map(|id| index(*id)).collect())
                .collect();
            let node_indices: Vec<usize> = node_ids.iter().map(|id| index(*id)).collect();

            let moves = crate::orthogonalize::orthogonalize(&points, &way_indices, &node_indices)
                .map_err(|error| match error {
                    crate::orthogonalize::OrthoError::Usage => EditError(
                        "usage: select ways with at most two nodes, or more than two nodes without ways"
                            .to_owned(),
                    ),
                    crate::orthogonalize::OrthoError::UnableToOrthogonalize(at) => {
                        EditError(format!("Unable to orthogonalize node {}", ids[at]))
                    }
                    other => EditError(other.to_string()),
                })?;

            let mut moved = 0;
            for (at, dx, dy) in moves {
                let (lat, lon) = lat_lon(points[at].0 + dx, points[at].1 + dy);
                let target = data.node_mut(ids[at]).expect("nodes checked above");
                if target.lat != lat || target.lon != lon {
                    target.lat = lat;
                    target.lon = lon;
                    target.modified = true;
                    moved += 1;
                }
            }
            Ok(moved)
        })
    }

    /// Squares up one way with the JOSM geometry.
    pub fn orthogonalize_way(&mut self, way: i64) -> Result<usize, EditError> {
        self.orthogonalize(&[way], &[])
    }

    /// Closes an open way by repeating its first node at the end (JOSM's draw
    /// mode close, also offered as a direct action). One undoable command.
    pub fn close_way(&mut self, way: i64) -> Result<(), EditError> {
        self.apply("Close way", |data, _| {
            let Some(target) = data.way_mut(way) else {
                return err(format!("way {way} does not exist"));
            };
            if target.deleted {
                return err(format!("way {way} is deleted"));
            }
            if target.is_closed() {
                return err(format!("way {way} is already closed"));
            }
            if target.nodes.len() < 3 {
                return err("a way needs at least three nodes to close");
            }
            let first = target.nodes[0];
            target.nodes.push(first);
            target.modified = true;
            Ok(())
        })
    }

    /// JOSM's `MirrorAction`: mirrors the nodes east-west around the middle of
    /// their bounding box. One undoable command.
    pub fn mirror_nodes(&mut self, nodes: &[i64]) -> Result<usize, EditError> {
        let coords: Vec<(f64, f64)> = nodes
            .iter()
            .filter_map(|id| self.data.node(*id))
            .filter(|node| !node.deleted)
            .map(|node| (node.lat, node.lon))
            .collect();
        if coords.is_empty() {
            return err("select at least one node or way to mirror");
        }
        let min = coords
            .iter()
            .map(|(_, lon)| *lon)
            .fold(f64::INFINITY, f64::min);
        let max = coords
            .iter()
            .map(|(_, lon)| *lon)
            .fold(f64::NEG_INFINITY, f64::max);
        let middle = (min + max) / 2.0;
        self.transform_node_coords("Mirror", nodes, |(lat, lon)| (lat, 2.0 * middle - lon))
    }

    /// Rotates the nodes around their centre by `degrees` (JOSM's
    /// `RotateCommand`, clockwise in screen terms when positive).
    pub fn rotate_nodes(&mut self, nodes: &[i64], degrees: f64) -> Result<usize, EditError> {
        let pivot = self.selection_center(nodes)?;
        let angle = degrees.to_radians();
        self.transform_node_coords("Rotate", nodes, |(lat, lon)| {
            let (x, y) = planar(lat, lon);
            let (px, py) = planar(pivot.0, pivot.1);
            let (dx, dy) = (x - px, y - py);
            // JOSM's RotateCommand turns clockwise on the map for a positive angle.
            let (nx, ny) = (
                px + angle.cos() * dx + angle.sin() * dy,
                py - angle.sin() * dx + angle.cos() * dy,
            );
            from_planar(nx, ny)
        })
    }

    /// Scales the nodes around their centre by `factor` (JOSM's
    /// `ScaleCommand`).
    pub fn scale_nodes(&mut self, nodes: &[i64], factor: f64) -> Result<usize, EditError> {
        if factor.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater) {
            return err("the scale factor must be positive");
        }
        let pivot = self.selection_center(nodes)?;
        self.transform_node_coords("Scale", nodes, |(lat, lon)| {
            let (x, y) = planar(lat, lon);
            let (px, py) = planar(pivot.0, pivot.1);
            from_planar(px + (x - px) * factor, py + (y - py) * factor)
        })
    }

    /// Mean position of the nodes, used as the pivot of rotate/scale.
    fn selection_center(&self, nodes: &[i64]) -> Result<(f64, f64), EditError> {
        let mut count = 0;
        let (mut lat, mut lon) = (0.0, 0.0);
        for id in nodes {
            if let Some(node) = self.data.node(*id).filter(|node| !node.deleted) {
                lat += node.lat;
                lon += node.lon;
                count += 1;
            }
        }
        if count == 0 {
            return err("select at least one node to transform");
        }
        Ok((lat / count as f64, lon / count as f64))
    }

    fn transform_node_coords(
        &mut self,
        label: &str,
        nodes: &[i64],
        mut transform: impl FnMut((f64, f64)) -> (f64, f64),
    ) -> Result<usize, EditError> {
        let unique: Vec<i64> = {
            let mut unique = nodes.to_vec();
            unique.sort_unstable();
            unique.dedup();
            unique
        };
        self.apply(label, |data, _| {
            let mut moved = 0;
            for id in &unique {
                let Some(node) = data.node_mut(*id) else {
                    return err(format!("node {id} does not exist"));
                };
                if node.deleted {
                    return err(format!("node {id} is deleted"));
                }
                let (lat, lon) = transform((node.lat, node.lon));
                if (node.lat - lat).abs() > 1e-12 || (node.lon - lon).abs() > 1e-12 {
                    node.lat = lat;
                    node.lon = lon;
                    node.modified = true;
                    moved += 1;
                }
            }
            Ok(moved)
        })
    }

    /// JOSM's `DistributeAction` for three or more selected nodes: the two
    /// furthest apart are the anchors and every other node is spread evenly
    /// along the line between them, keeping its order. One undoable command.
    pub fn distribute_nodes(&mut self, nodes: &[i64]) -> Result<usize, EditError> {
        if nodes.len() < 3 {
            return err("select at least three nodes to distribute");
        }
        let coords: Vec<(i64, (f64, f64))> = nodes
            .iter()
            .filter_map(|id| {
                self.data
                    .node(*id)
                    .map(|node| (*id, planar(node.lat, node.lon)))
            })
            .collect();
        if coords.len() < 3 {
            return err("the nodes do not exist");
        }
        let mut best = (f64::NEG_INFINITY, coords[0], coords[1]);
        for (index, first) in coords.iter().enumerate() {
            for second in coords.iter().skip(index + 1) {
                let distance =
                    ((first.1.0 - second.1.0).powi(2) + (first.1.1 - second.1.1).powi(2)).sqrt();
                if distance > best.0 {
                    best = (distance, *first, *second);
                }
            }
        }
        let (_, anchor_a, anchor_b) = best;
        let mut rest: Vec<(i64, (f64, f64))> = coords
            .iter()
            .copied()
            .filter(|(id, _)| *id != anchor_a.0 && *id != anchor_b.0)
            .collect();
        // Closest to A first: furthest from B goes next.
        rest.sort_by(|a, b| {
            let da = ((a.1.0 - anchor_b.1.0).powi(2) + (a.1.1 - anchor_b.1.1).powi(2)).sqrt();
            let db = ((b.1.0 - anchor_b.1.0).powi(2) + (b.1.1 - anchor_b.1.1).powi(2)).sqrt();
            db.total_cmp(&da).then(a.0.cmp(&b.0))
        });
        let count = rest.len() + 1;
        let mut moves = Vec::new();
        for (position, (id, _)) in rest.into_iter().enumerate() {
            let t = (position + 1) as f64 / count as f64;
            let x = anchor_a.1.0 + (anchor_b.1.0 - anchor_a.1.0) * t;
            let y = anchor_a.1.1 + (anchor_b.1.1 - anchor_a.1.1) * t;
            let (lat, lon) = from_planar(x, y);
            moves.push((id, lat, lon));
        }
        let moved = moves.len();
        if moved == 0 {
            return Ok(0);
        }
        self.move_nodes(&moves)?;
        Ok(moved)
    }

    /// JOSM's `DistributeAction` way case: one non-self-crossing way with at
    /// most two of its nodes selected; all its nodes are spread evenly along
    /// the line between the first and last (or between the selected anchors).
    pub fn distribute_along_way(&mut self, way: i64, keep: &[i64]) -> Result<usize, EditError> {
        let target = self.require_way(way)?.clone();
        if target.nodes.len() <= 2 {
            return Ok(0);
        }
        if target
            .nodes
            .iter()
            .enumerate()
            .any(|(index, node)| target.nodes[..index].contains(node))
        {
            return err("the way crosses itself; cannot distribute along it");
        }
        if keep.len() > 2 || keep.iter().any(|node| !target.nodes.contains(node)) {
            return err("select at most two nodes of the way");
        }
        let positions: Vec<(usize, (f64, f64))> = target
            .nodes
            .iter()
            .enumerate()
            .filter_map(|(index, id)| {
                self.data
                    .node(*id)
                    .map(|node| (index, planar(node.lat, node.lon)))
            })
            .collect();
        if positions.len() != target.nodes.len() {
            return err("the way has missing nodes");
        }
        let count = target.nodes.len();
        let (mut xa, mut dx) = {
            let first = positions[0].1;
            let last = positions[count - 1].1;
            (first.0, (last.0 - first.0) / (count - 1) as f64)
        };
        let mut ya = positions[0].1.1;
        let dy = (positions[count - 1].1.1 - ya) / (count - 1) as f64;
        match keep {
            [] => {}
            [one] => {
                let index = target.nodes.iter().position(|id| id == one).unwrap_or(0);
                let point = positions[index].1;
                xa = point.0 - dx * index as f64;
                ya = point.1 - dy * index as f64;
            }
            [one, two] => {
                let first = target.nodes.iter().position(|id| id == one).unwrap_or(0);
                let second = target.nodes.iter().position(|id| id == two).unwrap_or(0);
                let (first, second) = (first.min(second), first.max(second));
                if first == second {
                    return err("the two anchor nodes are the same");
                }
                let a = positions[first].1;
                let b = positions[second].1;
                dx = (b.0 - a.0) / (second - first) as f64;
                let dy2 = (b.1 - a.1) / (second - first) as f64;
                xa = a.0 - dx * first as f64;
                ya = a.1 - dy2 * first as f64;
                // The second anchor's y uses its own slope.
                let mut moves = Vec::new();
                for (index, id) in target.nodes.iter().enumerate() {
                    if keep.contains(id) {
                        continue;
                    }
                    let (lat, lon) = from_planar(xa + dx * index as f64, ya + dy2 * index as f64);
                    if let Some(node) = self.data.node(*id)
                        && ((node.lat - lat).abs() > 1e-12 || (node.lon - lon).abs() > 1e-12)
                    {
                        moves.push((*id, lat, lon));
                    }
                }
                let moved = moves.len();
                if moved == 0 {
                    return Ok(0);
                }
                self.move_nodes(&moves)?;
                return Ok(moved);
            }
            _ => return err("select at most two nodes of the way"),
        }
        let mut moves = Vec::new();
        for (index, id) in target.nodes.iter().enumerate() {
            if keep.contains(id) {
                continue;
            }
            let (lat, lon) = from_planar(xa + dx * index as f64, ya + dy * index as f64);
            if let Some(node) = self.data.node(*id)
                && ((node.lat - lat).abs() > 1e-12 || (node.lon - lon).abs() > 1e-12)
            {
                moves.push((*id, lat, lon));
            }
        }
        let moved = moves.len();
        if moved == 0 {
            return Ok(0);
        }
        self.move_nodes(&moves)?;
        Ok(moved)
    }

    /// JOSM's `SimplifyWayAction`: removes the unnecessary nodes of a way with
    /// Douglas-Peucker, keeping tagged nodes, nodes shared with other ways or
    /// relations, and nodes used more than once. `threshold` is the maximum
    /// error in meters. Returns how many nodes were removed.
    pub fn simplify_way(&mut self, way: i64, threshold: f64) -> Result<usize, EditError> {
        if threshold.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater) {
            return err("the maximum error must be positive");
        }
        let target = self.require_way(way)?.clone();
        let simplified = simplify_nodes(&self.data, &target, threshold);
        if simplified == target.nodes {
            return Ok(0);
        }
        let removed: Vec<i64> = {
            let mut removed = target.nodes.clone();
            removed.retain(|node| !simplified.contains(node));
            removed.sort_unstable();
            removed.dedup();
            removed
        };
        let count = removed.len();
        self.apply("Simplify way", |data, _| {
            let Some(target) = data.way_mut(way) else {
                return err(format!("way {way} does not exist"));
            };
            target.nodes = simplified.clone();
            target.modified = true;
            for node in &removed {
                let still_used = data.ways.values().any(|candidate| {
                    !candidate.deleted && candidate.id != way && candidate.nodes.contains(node)
                }) || data.relations.values().any(|relation| {
                    !relation.deleted
                        && relation
                            .members
                            .iter()
                            .any(|member| member.kind == "node" && member.id == *node)
                });
                if !still_used && let Some(candidate) = data.node_mut(*node) {
                    candidate.deleted = true;
                    candidate.modified = true;
                }
            }
            Ok(count)
        })
    }

    /// Extrudes one way segment by a geographic delta (JOSM `ExtrudeAction`):
    /// two new nodes are inserted between the segment's endpoints, which turns
    /// a line into a rectangle and a single-segment way into a closed area.
    /// Returns the ids of the two new nodes.
    pub fn extrude_segment(
        &mut self,
        way: i64,
        segment: usize,
        dlat: f64,
        dlon: f64,
    ) -> Result<(i64, i64), EditError> {
        self.apply("Extrude segment", |data, ids| {
            if dlat == 0.0 && dlon == 0.0 {
                return err("the extrusion has no offset");
            }
            let Some(target) = data.way(way) else {
                return err(format!("way {way} does not exist"));
            };
            if target.deleted {
                return err(format!("way {way} is deleted"));
            }
            let nodes = target.nodes.clone();
            let len = nodes.len();
            if len < 2 {
                return err(format!("way {way} has no segments"));
            }
            let closed = target.is_closed();
            let wraps = segment == len - 1 && closed;
            if segment >= len - 1 && !wraps {
                return err(format!("segment {segment} is not part of way {way}"));
            }
            let first = nodes[segment];
            let second = if wraps { nodes[0] } else { nodes[segment + 1] };
            let (Some(a), Some(b)) = (data.node(first), data.node(second)) else {
                return err("the segment's nodes do not exist");
            };
            let (a_lat, a_lon, b_lat, b_lon) = (a.lat, a.lon, b.lat, b.lon);

            let new_first = ids.new_node();
            let new_second = ids.new_node();
            for (id, lat, lon) in [
                (new_first, a_lat + dlat, a_lon + dlon),
                (new_second, b_lat + dlat, b_lon + dlon),
            ] {
                let mut node = Node::new(id, lat, lon);
                node.modified = true;
                data.insert_node(node);
            }
            let Some(target) = data.way_mut(way) else {
                return err(format!("way {way} does not exist"));
            };
            let insert_at = segment + 1;
            target
                .nodes
                .splice(insert_at..insert_at, [new_first, new_second]);
            if len == 2 && !closed {
                let first = target.nodes[0];
                target.nodes.push(first);
            }
            target.modified = true;
            Ok((new_first, new_second))
        })
    }

    /// JOSM's `CreateMultipolygonAction`: turns the selected closed ways into
    /// one `type=multipolygon` relation. The roles are guessed by nesting (a
    /// ring inside an odd number of other rings is `inner`), and the tags of
    /// the outer ways move to the relation unless they conflict or are linear
    /// tags. Returns the new relation id.
    pub fn create_multipolygon(&mut self, ways: &[i64]) -> Result<i64, EditError> {
        self.apply("Create multipolygon", |data, ids| {
            if ways.is_empty() {
                return err("select at least one way");
            }
            let mut input: Vec<Way> = Vec::new();
            for id in ways {
                match data.way(*id) {
                    Some(way) if !way.deleted => {
                        if !way.is_closed() {
                            return err(format!("way {id} is not closed"));
                        }
                        if !input.iter().any(|known| known.id == way.id) {
                            input.push(way.clone());
                        }
                    }
                    Some(_) => return err(format!("way {id} is deleted")),
                    None => return err(format!("way {id} does not exist")),
                }
            }
            for way in &input {
                if data.relations.values().any(|relation| {
                    !relation.deleted
                        && relation.tags.get("type") == Some("multipolygon")
                        && relation
                            .members
                            .iter()
                            .any(|member| member.kind == "way" && member.id == way.id)
                }) {
                    return err(format!(
                        "way {} is already a member of a multipolygon relation",
                        way.id
                    ));
                }
            }

            // Biggest ring first, then inner/outer by how many rings contain it.
            input.sort_by(|a, b| {
                ring_area(data, b)
                    .total_cmp(&ring_area(data, a))
                    .then(a.id.cmp(&b.id))
            });
            let mut members = Vec::with_capacity(input.len());
            for (index, way) in input.iter().enumerate() {
                let point = ring_sample_point(data, way)?;
                let depth = input
                    .iter()
                    .enumerate()
                    .filter(|(other, ring)| *other != index && ring_contains(data, ring, point))
                    .count();
                members.push(Member {
                    kind: "way".to_owned(),
                    id: way.id,
                    role: if depth % 2 == 0 { "outer" } else { "inner" }.to_owned(),
                });
            }

            let relation_id = ids.new_relation();
            let outer_ids: Vec<i64> = members
                .iter()
                .filter(|member| member.role == "outer")
                .map(|member| member.id)
                .collect();
            let outer_ways: Vec<Way> = input
                .iter()
                .filter(|way| outer_ids.contains(&way.id))
                .cloned()
                .collect();
            let tags = multipolygon_tags(&outer_ways);
            for (key, _) in tags.iter() {
                if key == "type" {
                    continue;
                }
                for id in &outer_ids {
                    if let Some(way) = data.way_mut(*id) {
                        way.tags.remove(key);
                        way.modified = true;
                    }
                }
            }
            let mut relation = Relation::new(relation_id);
            relation.tags = tags;
            relation.members = members;
            relation.modified = true;
            data.insert_relation(relation);
            Ok(relation_id)
        })
    }

    /// JOSM's `CreateMultipolygonAction` in update mode (Ctrl+Shift+B):
    /// recomputes the outer/inner roles of an existing multipolygon relation
    /// from its way members plus any selected ways, keeps the old member
    /// order, drops duplicate and non-way members and adds newly selected
    /// ways. Tags that all outer ways share move onto the relation like in the
    /// create action. Returns the number of members after the update, or 0
    /// when nothing changed.
    pub fn update_multipolygon(
        &mut self,
        relation_id: i64,
        ways: &[i64],
    ) -> Result<usize, EditError> {
        self.apply("Update multipolygon", |data, _ids| {
            let old = match data.relation(relation_id) {
                Some(relation) if !relation.deleted => relation.clone(),
                Some(_) => return err(format!("relation {relation_id} is deleted")),
                None => return err(format!("relation {relation_id} does not exist")),
            };
            if old.tags.get("type") != Some("multipolygon") {
                return err(format!("relation {relation_id} is not a multipolygon"));
            }

            let mut ids: Vec<i64> = old
                .members
                .iter()
                .filter(|member| member.kind == "way")
                .map(|member| member.id)
                .collect();
            for id in ways {
                if !ids.contains(id) {
                    ids.push(*id);
                }
            }

            let mut input: Vec<Way> = Vec::new();
            for id in ids {
                match data.way(id) {
                    Some(way) if !way.deleted => {
                        if !way.is_closed() {
                            return err(format!("way {id} is not closed"));
                        }
                        if !input.iter().any(|known| known.id == way.id) {
                            input.push(way.clone());
                        }
                    }
                    Some(_) => return err(format!("way {id} is deleted")),
                    None => return err(format!("way {id} does not exist")),
                }
            }
            if input.is_empty() {
                return err("the multipolygon has no usable ways");
            }

            input.sort_by(|a, b| {
                ring_area(data, b)
                    .total_cmp(&ring_area(data, a))
                    .then(a.id.cmp(&b.id))
            });
            let mut calculated = Vec::with_capacity(input.len());
            for (index, way) in input.iter().enumerate() {
                let point = ring_sample_point(data, way)?;
                let depth = input
                    .iter()
                    .enumerate()
                    .filter(|(other, ring)| *other != index && ring_contains(data, ring, point))
                    .count();
                calculated.push(Member {
                    kind: "way".to_owned(),
                    id: way.id,
                    role: if depth % 2 == 0 { "outer" } else { "inner" }.to_owned(),
                });
            }

            // Keep the old order, update roles in place and append the new
            // ways at the end. Non-way and duplicate members are dropped.
            let mut merged: Vec<Member> = Vec::new();
            let mut changed = false;
            for member in &old.members {
                if member.kind != "way" {
                    changed = true;
                    continue;
                }
                let Some(computed) = calculated.iter().find(|new| new.id == member.id) else {
                    changed = true;
                    continue;
                };
                if member.role != computed.role {
                    changed = true;
                }
                if merged.iter().any(|known| known.id == computed.id) {
                    changed = true;
                } else {
                    merged.push(computed.clone());
                }
            }
            for computed in &calculated {
                if !merged.iter().any(|known| known.id == computed.id) {
                    merged.push(computed.clone());
                    changed = true;
                }
            }
            if !changed {
                return Ok(0);
            }

            let outer: Vec<Way> = input
                .iter()
                .filter(|way| {
                    merged
                        .iter()
                        .any(|member| member.id == way.id && member.role == "outer")
                })
                .cloned()
                .collect();
            let moved = multipolygon_tags(&outer);
            let mut tags = old.tags.clone();
            for (key, value) in moved.iter() {
                if key == "type" {
                    continue;
                }
                match tags.get(key) {
                    None => tags.put(key, value),
                    // A differing relation value wins; the way keeps its tag
                    // instead of losing a conflicting value.
                    Some(existing) if existing != value => continue,
                    Some(_) => {}
                }
                for way in &outer {
                    if let Some(way) = data.way_mut(way.id) {
                        if way.tags.get(key) == Some(value) {
                            way.tags.remove(key);
                            way.modified = true;
                        }
                    }
                }
            }

            let mut relation = old;
            relation.members = merged;
            relation.tags = tags;
            relation.modified = true;
            let member_count = relation.members.len();
            data.insert_relation(relation);
            Ok(member_count)
        })
    }

    /// JOSM's `JoinAreasAction` for the common case: joins overlapping closed
    /// ways (and the members of selected multipolygon relations) into the
    /// boundary of their union. Shared segments cancel, the remaining edges
    /// are assembled into rings, and nested rings become `inner` members of
    /// one multipolygon relation. Ways must share whole segments or nodes;
    /// crossings between segments are not split yet.
    /// JOSM's `JoinAreasAction.join`: joins the selected closed ways (and the ways of the
    /// selected multipolygon relations) into their union, inserting intersections, splitting
    /// the ways there, reassembling the rings and fixing the relations.
    pub fn join_areas(
        &mut self,
        ways: &[i64],
        relations: &[i64],
    ) -> Result<JoinAreasReport, EditError> {
        self.apply("Join areas", |data, ids| {
            let mut input: Vec<i64> = Vec::new();
            for id in ways {
                if !input.contains(id) {
                    input.push(*id);
                }
            }
            for id in relations {
                let Some(relation) = data.relation(*id).filter(|relation| !relation.deleted) else {
                    continue;
                };
                for member in &relation.members {
                    if member.kind != "way" || input.contains(&member.id) {
                        continue;
                    }
                    if let Some(way) = data
                        .way(member.id)
                        .filter(|way| !way.deleted && way.is_closed())
                    {
                        input.push(way.id);
                    }
                }
            }
            if input.is_empty() {
                return err("the selection has no closed ways to join");
            }
            let outcome = crate::join_areas::join_areas_command(data, ids, &input)
                .map_err(|error| EditError(error.0))?;
            Ok(JoinAreasReport {
                relation: outcome.relation,
                ways: outcome.ways,
            })
        })
    }

    pub fn extend_way(&mut self, way: i64, node: i64, at_start: bool) -> Result<(), EditError> {
        self.extend_way_nodes(way, &[node], at_start)
    }

    /// Appends (or prepends) several nodes to a way as one undoable command. This is the
    /// draw tool's "extend an existing way" click sequence.
    pub fn extend_way_nodes(
        &mut self,
        way: i64,
        nodes: &[i64],
        at_start: bool,
    ) -> Result<(), EditError> {
        self.apply("Extend way", |data, _| {
            for node in nodes {
                if data.node(*node).is_none() {
                    return err(format!("node {node} does not exist"));
                }
            }
            let Some(target) = data.way_mut(way) else {
                return err(format!("way {way} does not exist"));
            };
            if target.deleted {
                return err(format!("way {way} is deleted"));
            }
            if at_start {
                for node in nodes.iter().rev() {
                    target.nodes.insert(0, *node);
                }
            } else {
                target.nodes.extend(nodes.iter().copied());
            }
            target.modified = true;
            Ok(())
        })
    }

    /// JOSM's `JoinNodeWayAction`: inserts an existing node into a way segment,
    /// optionally moving it onto the segment first (`position`), as one command.
    pub fn join_node_to_way(
        &mut self,
        node: i64,
        way: i64,
        index: usize,
        position: Option<(f64, f64)>,
    ) -> Result<(), EditError> {
        self.apply("Join node to way", |data, _| {
            match data.node(node) {
                Some(candidate) if !candidate.deleted => {}
                Some(_) => return err(format!("node {node} is deleted")),
                None => return err(format!("node {node} does not exist")),
            }
            let position_after = insert_position(data, way, index)?;
            if let Some(nodes) = data.way(way).map(|target| &target.nodes) {
                let first = nodes.get(index).copied();
                let second = nodes
                    .get(index + 1)
                    .copied()
                    .or_else(|| nodes.first().copied());
                if first == Some(node) || second == Some(node) {
                    return err(format!("way {way} already contains node {node} here"));
                }
            }
            if let Some((lat, lon)) = position {
                let moved = data.node_mut(node).expect("node checked above");
                moved.lat = lat;
                moved.lon = lon;
                moved.modified = true;
            }
            let target = data.way_mut(way).expect("way checked by insert_position");
            target.nodes.insert(position_after, node);
            target.modified = true;
            Ok(())
        })
    }

    /// Inserts an existing node into the segment that starts at `index` (JOSM's
    /// `DrawAction.insertNodeIntoAllNearbySegments`). For a closed way the wrap-around
    /// segment (`index == len - 1`) inserts before the repeated first node.
    pub fn insert_node_into_way(
        &mut self,
        way: i64,
        index: usize,
        node: i64,
    ) -> Result<(), EditError> {
        self.apply("Insert node into way", |data, _| {
            if data.node(node).is_none_or(|node| node.deleted) {
                return err(format!("node {node} does not exist"));
            }
            let position = insert_position(data, way, index)?;
            let target = data.way_mut(way).expect("way checked by insert_position");
            target.nodes.insert(position, node);
            target.modified = true;
            Ok(())
        })
    }

    /// Creates a node at `lat`/`lon` and inserts it into a way segment as one command
    /// (JOSM's `AddCommand` + `ChangeNodesCommand` sequence for "Add node into way").
    pub fn add_node_into_way(
        &mut self,
        way: i64,
        index: usize,
        lat: f64,
        lon: f64,
    ) -> Result<i64, EditError> {
        self.apply("Add node into way", |data, ids| {
            let position = insert_position(data, way, index)?;
            let id = ids.new_node();
            let mut node = Node::new(id, lat, lon);
            node.modified = true;
            data.insert_node(node);
            let target = data.way_mut(way).expect("way checked by insert_position");
            target.nodes.insert(position, id);
            target.modified = true;
            Ok(id)
        })
    }

    /// JOSM's `DeleteCommand.delete`: deletes the primitives, detaches them from their
    /// parent ways and relations, deletes ways that would drop below two nodes and
    /// relations that would become empty. With `also_delete_nodes_in_way` untagged nodes
    /// that are only used by the deleted ways are deleted too (JOSM's default for ways).
    pub fn delete_detaching(
        &mut self,
        primitives: &[Primitive],
        also_delete_nodes_in_way: bool,
    ) -> Result<DeleteReport, EditError> {
        self.apply("Delete", |data, _| {
            let mut to_delete = unique_live(data, primitives)?;

            if also_delete_nodes_in_way {
                let ways: Vec<i64> = to_delete
                    .iter()
                    .filter_map(|primitive| match primitive {
                        Primitive::Way(id) => Some(*id),
                        _ => None,
                    })
                    .collect();
                for way in ways {
                    let nodes = match data.way(way) {
                        Some(way) => way.nodes.clone(),
                        None => continue,
                    };
                    for node in nodes {
                        if to_delete.contains(&Primitive::Node(node)) {
                            continue;
                        }
                        let Some(candidate) = data.node(node) else {
                            continue;
                        };
                        if candidate.deleted || !candidate.tags.is_empty() {
                            continue;
                        }
                        let used_outside = data.ways.values().any(|parent| {
                            !parent.deleted
                                && !to_delete.contains(&Primitive::Way(parent.id))
                                && parent.nodes.contains(&node)
                        }) || data.relations.values().any(|relation| {
                            !relation.deleted
                                && relation
                                    .members
                                    .iter()
                                    .any(|member| member.kind == "node" && member.id == node)
                        });
                        if !used_outside {
                            to_delete.push(Primitive::Node(node));
                        }
                    }
                }
            }

            // Ways that lose nodes and would keep fewer than two are deleted as a whole.
            let nodes_to_remove: Vec<i64> = to_delete
                .iter()
                .filter_map(|primitive| match primitive {
                    Primitive::Node(id) => Some(*id),
                    _ => None,
                })
                .collect();
            let ways_to_check: Vec<i64> = data
                .ways
                .values()
                .filter(|way| {
                    !way.deleted
                        && !to_delete.contains(&Primitive::Way(way.id))
                        && way.nodes.iter().any(|node| nodes_to_remove.contains(node))
                })
                .map(|way| way.id)
                .collect();
            for way in ways_to_check {
                let remaining = data
                    .way(way)
                    .map(|way| {
                        way.nodes
                            .iter()
                            .filter(|node| !nodes_to_remove.contains(node))
                            .count()
                    })
                    .unwrap_or(0);
                if remaining < 2 {
                    to_delete.push(Primitive::Way(way));
                }
            }

            // Relations that lose every member are deleted with them.
            let relations_to_check: Vec<i64> = data
                .relations
                .values()
                .filter(|relation| {
                    !relation.deleted
                        && !to_delete.contains(&Primitive::Relation(relation.id))
                        && relation
                            .members
                            .iter()
                            .any(|member| to_delete.contains(&member_primitive(member)))
                })
                .map(|relation| relation.id)
                .collect();
            for relation in relations_to_check {
                let remaining = data
                    .relation(relation)
                    .map(|relation| {
                        relation
                            .members
                            .iter()
                            .filter(|member| !to_delete.contains(&member_primitive(member)))
                            .count()
                    })
                    .unwrap_or(0);
                if remaining == 0 {
                    to_delete.push(Primitive::Relation(relation));
                }
            }

            let mut report = DeleteReport::default();
            for id in data.ways.keys().copied().collect::<Vec<_>>() {
                let way = data.ways.get_mut(&id).expect("way key from the same map");
                if way.deleted || to_delete.contains(&Primitive::Way(way.id)) {
                    continue;
                }
                let before = way.nodes.clone();
                way.nodes.retain(|node| !nodes_to_remove.contains(node));
                if way.nodes != before {
                    way.modified = true;
                    report.changed_ways.push(way.id);
                }
            }
            for id in data.relations.keys().copied().collect::<Vec<_>>() {
                let relation = data
                    .relations
                    .get_mut(&id)
                    .expect("relation key from the same map");
                if relation.deleted || to_delete.contains(&Primitive::Relation(relation.id)) {
                    continue;
                }
                let before = relation.members.len();
                relation
                    .members
                    .retain(|member| !to_delete.contains(&member_primitive(member)));
                if relation.members.len() != before {
                    relation.modified = true;
                    report.changed_relations.push(relation.id);
                }
            }
            for primitive in &to_delete {
                mark_deleted(data, *primitive);
            }
            report.deleted = to_delete;
            Ok(report)
        })
    }

    /// JOSM's `DeleteCommand.deleteWithReferences`: deletes the primitives and every
    /// primitive that references them (nodes -> ways -> relations, ways -> relations).
    pub fn delete_with_references(
        &mut self,
        primitives: &[Primitive],
    ) -> Result<DeleteReport, EditError> {
        self.apply("Delete with references", |data, _| {
            let mut to_delete = unique_live(data, primitives)?;
            // JOSM's DeleteCommand.deleteWithReferences adds the direct referrers of the
            // selection once (OsmPrimitive.getReferrer); it does not cascade to the referrers
            // of those referrers.
            let original = to_delete.clone();
            for way in data.ways.values() {
                if way.deleted || to_delete.contains(&Primitive::Way(way.id)) {
                    continue;
                }
                if way
                    .nodes
                    .iter()
                    .any(|node| original.contains(&Primitive::Node(*node)))
                {
                    to_delete.push(Primitive::Way(way.id));
                }
            }
            for relation in data.relations.values() {
                if relation.deleted || to_delete.contains(&Primitive::Relation(relation.id)) {
                    continue;
                }
                if relation
                    .members
                    .iter()
                    .any(|member| original.contains(&member_primitive(member)))
                {
                    to_delete.push(Primitive::Relation(relation.id));
                }
            }
            for primitive in &to_delete {
                mark_deleted(data, *primitive);
            }
            Ok(DeleteReport {
                deleted: to_delete,
                changed_ways: Vec::new(),
                changed_relations: Vec::new(),
            })
        })
    }

    /// JOSM's `SplitWayCommand.split(way, atNodes, selection)` with `keepLongestChunk`.
    /// Returns the ids of the newly created ways (the original keeps its id).
    pub fn split_way(&mut self, way: i64, at_nodes: &[i64]) -> Result<Vec<i64>, EditError> {
        self.apply("Split way", |data, ids| {
            split_way_in(data, ids, way, at_nodes)
        })
    }

    /// JOSM's `SplitMode` segment click: inserts a node at the clicked position of
    /// the segment and splits the way there as one undoable command. Returns the
    /// ids of the new chunk ways.
    pub fn split_way_at_segment(
        &mut self,
        way: i64,
        index: usize,
        lat: f64,
        lon: f64,
    ) -> Result<Vec<i64>, EditError> {
        self.apply("Split way", |data, ids| {
            let position = insert_position(data, way, index)?;
            let node = ids.new_node();
            let mut inserted = Node::new(node, lat, lon);
            inserted.modified = true;
            data.insert_node(inserted);
            let target = data.way_mut(way).expect("way checked by insert_position");
            target.nodes.insert(position, node);
            target.modified = true;
            split_way_in(data, ids, way, &[node])
        })
    }

    /// JOSM's `CombineWayAction.combineWaysWorker`: joins the ways into one path, keeps the
    /// first existing way as target, copies tags that do not conflict and deletes the rest.
    pub fn combine_ways(&mut self, ways: &[i64]) -> Result<i64, EditError> {
        self.apply("Combine ways", |data, _| {
            if ways.len() < 2 {
                return err("at least two ways are required");
            }
            let mut input = Vec::with_capacity(ways.len());
            for id in ways {
                match data.way(*id) {
                    Some(way) if !way.deleted => input.push(way.clone()),
                    Some(_) => return err(format!("way {id} is deleted")),
                    None => return err(format!("way {id} does not exist")),
                }
            }

            let path = join_ways(&input)?;
            let target_index = input
                .iter()
                .position(|way| way.id > 0)
                .unwrap_or(input.len() - 1);
            let target_id = input[target_index].id;

            // Tag union: a key is copied only when every way that has it agrees on the value.
            let mut merged = input[target_index].tags.clone();
            for (key, value) in union_tags(&input) {
                if merged.get(key).is_none() {
                    merged.put(key, value);
                }
            }

            {
                let target = data.way_mut(target_id).expect("target checked above");
                target.nodes = path;
                target.tags = merged;
                target.modified = true;
            }
            for way in &input {
                if way.id == target_id {
                    continue;
                }
                let target = data.way_mut(way.id).expect("way checked above");
                target.deleted = true;
                target.nodes.clear();
                target.modified = true;
            }
            // CombinePrimitiveResolverDialog resolves relation membership in headless mode
            // only when every decision is resolved; otherwise no relation is touched.
            let way_ids: Vec<i64> = input.iter().map(|way| way.id).collect();
            let way_tags: Vec<&Tags> = input.iter().map(|way| &way.tags).collect();
            let tags_resolved = !tags_conflict(&way_tags);
            for (id, members) in relation_updates(
                data,
                "way",
                &way_ids,
                target_id,
                false,
                tags_resolved,
            )
            .unwrap_or_default()
            {
                if let Some(relation) = data.relation_mut(id) {
                    relation.members = members;
                    relation.modified = true;
                }
            }
            Ok(target_id)
        })
    }

    /// Reverses a way's node order and applies JOSM's directional tag corrections
    /// (`ReverseWayTagCorrector`): oneway/incline/direction values, left/right and
    /// forward/backward keys, node tags and relation member roles.
    pub fn reverse_way(&mut self, way: i64) -> Result<(), EditError> {
        self.apply("Reverse way", |data, _| {
            let Some(target) = data.way(way) else {
                return err(format!("way {way} does not exist"));
            };
            if target.deleted {
                return err(format!("way {way} is deleted"));
            }
            let nodes = target.nodes.clone();
            let way_corrections = tag_corrections(&target.tags);
            let mut node_corrections = Vec::new();
            for id in &nodes {
                if let Some(node) = data.node(*id) {
                    let corrections = tag_corrections(&node.tags);
                    if !corrections.is_empty() {
                        node_corrections.push((*id, corrections));
                    }
                }
            }
            let mut role_corrections = Vec::new();
            for relation in data.relations.values() {
                if relation.deleted {
                    continue;
                }
                for (position, member) in relation.members.iter().enumerate() {
                    if member.kind == "way" && member.id == way && !member.role.is_empty() {
                        let new_role = combined_switchers(&member.role);
                        if new_role != member.role {
                            role_corrections.push((relation.id, position, new_role));
                        }
                    }
                }
            }

            if let Some(target) = data.way_mut(way) {
                apply_tag_corrections(&mut target.tags, &way_corrections);
                target.nodes.reverse();
                target.modified = true;
            }
            for (id, corrections) in node_corrections {
                if let Some(node) = data.node_mut(id) {
                    apply_tag_corrections(&mut node.tags, &corrections);
                    node.modified = true;
                }
            }
            for (relation_id, position, role) in role_corrections {
                if let Some(relation) = data.relation_mut(relation_id) {
                    if let Some(member) = relation.members.get_mut(position) {
                        member.role = role;
                    }
                    relation.modified = true;
                }
            }
            Ok(())
        })
    }

    /// JOSM's `MergeNodesAction.mergeNodes(nodes, target, target)`: target keeps its
    /// location, sources are replaced in ways and deleted.
    pub fn merge_nodes(&mut self, target: i64, sources: &[i64]) -> Result<(), EditError> {
        self.merge_nodes_inner(target, sources, false)
    }

    /// Like [`Self::merge_nodes`], but refuses when the nodes have conflicting
    /// tag values or an undecided relation membership: JOSM's interactive
    /// merge dialog would have asked, and a validator fix has nobody to ask.
    pub fn merge_nodes_checked(&mut self, target: i64, sources: &[i64]) -> Result<(), EditError> {
        self.merge_nodes_inner(target, sources, true)
    }

    fn merge_nodes_inner(
        &mut self,
        target: i64,
        sources: &[i64],
        strict: bool,
    ) -> Result<(), EditError> {
        self.apply("Merge nodes", |data, _| {
            if data.node(target).is_none() {
                return err(format!("node {target} does not exist"));
            }
            let mut all = vec![target];
            all.extend(sources.iter().copied().filter(|id| *id != target));

            let mut tags = match data.node(target) {
                Some(node) => node.tags.clone(),
                None => return err(format!("node {target} does not exist")),
            };
            let mut nodes = Vec::new();
            for id in &all {
                match data.node(*id) {
                    Some(node) if !node.deleted => nodes.push(node.tags.clone()),
                    Some(_) => return err(format!("node {id} is deleted")),
                    None => return err(format!("node {id} does not exist")),
                }
            }
            let node_tags: Vec<&Tags> = nodes.iter().collect();
            let tags_resolved = !tags_conflict(&node_tags);
            if strict && !tags_resolved {
                return err("the nodes have conflicting tags");
            }
            let relation_updates =
                relation_updates(data, "node", &all, target, true, tags_resolved);
            if strict && relation_updates.is_none() {
                return err("the relation membership cannot be merged safely");
            }
            // Union of non-conflicting tags, in target order.
            for (key, value) in union_tags_generic(&nodes) {
                if tags.get(key).is_none() {
                    tags.put(key, value);
                }
            }

            let mut ways_to_delete = Vec::new();
            for id in data.ways.keys().copied().collect::<Vec<_>>() {
                let way = data.ways.get_mut(&id).expect("way key from the same map");
                let mut changed = false;
                let mut collapsed: Vec<i64> = Vec::with_capacity(way.nodes.len());
                for node in &way.nodes {
                    let replacement = if all.contains(node) { target } else { *node };
                    if replacement != *node {
                        changed = true;
                    }
                    // `fixParentWays`: collapse a run of merged nodes to one target occurrence.
                    if replacement == target && collapsed.last() == Some(&target) {
                        continue;
                    }
                    collapsed.push(replacement);
                }
                if !changed {
                    continue;
                }
                if collapsed.len() < 2 {
                    ways_to_delete.push(way.id);
                } else {
                    way.nodes = collapsed;
                    way.modified = true;
                }
            }
            for id in ways_to_delete {
                if let Some(way) = data.way_mut(id) {
                    way.deleted = true;
                    way.nodes.clear();
                    way.modified = true;
                }
            }
            // Relation membership was resolved above, before any mutation.
            // The permissive workflow command keeps JOSM's no-command result
            // when the model is unresolved; the checked validator fix has
            // already returned an error in that case.
            for (id, members) in relation_updates.unwrap_or_default() {
                if let Some(relation) = data.relation_mut(id) {
                    relation.members = members;
                    relation.modified = true;
                }
            }

            {
                let node = data.node_mut(target).expect("target checked above");
                node.tags = tags;
                node.modified = true;
            }
            for source in all.iter().filter(|id| **id != target) {
                let node = data.node_mut(*source).expect("checked above");
                node.deleted = true;
                node.modified = true;
            }
            Ok(())
        })
    }

    /// JOSM's `RemoveNodesCommand`: removes nodes from a way's node list, so the
    /// way connects their neighbours directly (the nodes themselves stay).
    pub fn remove_nodes_from_way(&mut self, way: i64, nodes: &[i64]) -> Result<(), EditError> {
        self.apply("Remove nodes from way", |data, _| {
            let Some(target) = data.way_mut(way) else {
                return err(format!("way {way} does not exist"));
            };
            if target.deleted {
                return err(format!("way {way} is deleted"));
            }
            let before = target.nodes.len();
            target.nodes.retain(|node| !nodes.contains(node));
            if target.nodes.len() == before {
                return err(format!("way {way} does not contain any of the nodes"));
            }
            target.modified = true;
            Ok(())
        })
    }

    /// JOSM's `UnGlueAction`: duplicates a node shared by several ways (or used
    /// several times by one way) so each reference gets its own node. The
    /// original keeps its id, tags and relation memberships; clones copy its
    /// coordinates and tags but are new nodes. `way` restricts the operation to
    /// one way. Returns the new node ids.
    pub fn unglue_node(&mut self, node: i64, way: Option<i64>) -> Result<Vec<i64>, EditError> {
        self.apply("Unglue node", |data, ids| {
            match data.node(node) {
                Some(candidate) if !candidate.deleted => {}
                Some(_) => return err(format!("node {node} is deleted")),
                None => return err(format!("node {node} does not exist")),
            }
            let mut targets: Vec<Way> = data
                .ways
                .values()
                .filter(|way| !way.deleted && way.nodes.contains(&node))
                .cloned()
                .collect();
            if let Some(only) = way {
                targets.retain(|way| way.id == only);
                if targets.is_empty() {
                    return err(format!("way {only} does not use node {node}"));
                }
            } else {
                // JOSM keeps the preferred way unchanged: existing unmodified ways
                // first, then ways with more referrers, then non-endpoint uses.
                targets.sort_by_key(|way| {
                    let referrers = data
                        .relations
                        .values()
                        .filter(|relation| {
                            !relation.deleted
                                && relation
                                    .members
                                    .iter()
                                    .any(|member| member.kind == "way" && member.id == way.id)
                        })
                        .count();
                    let endpoint =
                        way.nodes.first() == Some(&node) || way.nodes.last() == Some(&node);
                    (
                        !(way.id > 0 && !way.modified),
                        std::cmp::Reverse(referrers),
                        endpoint,
                    )
                });
            }

            let mut clones = Vec::new();
            for (index, target) in targets.iter().enumerate() {
                let positions: Vec<usize> = target
                    .nodes
                    .iter()
                    .enumerate()
                    .filter(|(_, id)| **id == node)
                    .map(|(position, _)| position)
                    .collect();
                let mut nodes = target.nodes.clone();
                if index == 0 {
                    // The first way keeps the first occurrence; closed or
                    // self-crossing ways get a clone for every later one.
                    for position in positions.iter().skip(1).rev() {
                        let clone = clone_node(data, ids, node);
                        nodes[*position] = clone;
                        clones.push(clone);
                    }
                    if nodes == target.nodes {
                        continue;
                    }
                } else {
                    let clone = clone_node(data, ids, node);
                    for position in &positions {
                        nodes[*position] = clone;
                    }
                    clones.push(clone);
                }
                let changed = data.way_mut(target.id).expect("target checked above");
                changed.nodes = nodes;
                changed.modified = true;
            }
            if clones.is_empty() {
                return err("this node is not glued to anything else");
            }
            Ok(clones)
        })
    }

    /// JOSM's paste of copied primitives (`AddPrimitivesCommand`): inserts the
    /// clipboard with fresh ids, remapping internal references and moving the
    /// nodes by `offset` (lat/lon delta). One undoable command. Returns the new
    /// primitives in node, way, relation order.
    pub fn paste(
        &mut self,
        clipboard: &Clipboard,
        offset: (f64, f64),
    ) -> Result<Vec<Primitive>, EditError> {
        if clipboard.is_empty() {
            return err("the clipboard is empty");
        }
        self.apply("Paste", |data, ids| {
            let mut pasted = Vec::with_capacity(clipboard.len());
            let mut node_map: Vec<(i64, i64)> = Vec::new();
            for node in &clipboard.nodes {
                let id = ids.new_node();
                node_map.push((node.id, id));
                let mut copy = node.clone();
                copy.id = id;
                copy.lat += offset.0;
                copy.lon += offset.1;
                copy.meta = crate::model::OsmMeta::default();
                copy.deleted = false;
                copy.modified = true;
                data.insert_node(copy);
                pasted.push(Primitive::Node(id));
            }
            let mut way_map: Vec<(i64, i64)> = Vec::new();
            for way in &clipboard.ways {
                let id = ids.new_way();
                way_map.push((way.id, id));
                let mut nodes = Vec::with_capacity(way.nodes.len());
                for node in &way.nodes {
                    match node_map.iter().find(|(old, _)| old == node) {
                        Some((_, new)) => nodes.push(*new),
                        None => {
                            return err(format!(
                                "the clipboard is incomplete: way {} misses node {node}",
                                way.id
                            ));
                        }
                    }
                }
                let mut copy = way.clone();
                copy.id = id;
                copy.nodes = nodes;
                copy.meta = crate::model::OsmMeta::default();
                copy.deleted = false;
                copy.modified = true;
                data.insert_way(copy);
                pasted.push(Primitive::Way(id));
            }
            for relation in &clipboard.relations {
                let id = ids.new_relation();
                let mut members = Vec::with_capacity(relation.members.len());
                for member in &relation.members {
                    let mapped = match member.kind.as_str() {
                        "way" => way_map.iter().find(|(old, _)| *old == member.id),
                        "relation" => None,
                        _ => node_map.iter().find(|(old, _)| *old == member.id),
                    };
                    let mut copy = member.clone();
                    if let Some((_, new)) = mapped {
                        copy.id = *new;
                    }
                    members.push(copy);
                }
                let mut copy = relation.clone();
                copy.id = id;
                copy.members = members;
                copy.meta = crate::model::OsmMeta::default();
                copy.deleted = false;
                copy.modified = true;
                data.insert_relation(copy);
                pasted.push(Primitive::Relation(id));
            }
            Ok(pasted)
        })
    }

    /// JOSM's `DeleteCommand.deleteWaySegment`: removes the segment starting at
    /// `index`. A way with fewer than three nodes is deleted (its nodes stay), a
    /// closed way is opened, an open way is shortened, or split in two when both
    /// parts keep at least two nodes. Returns the id of the new way on a split.
    pub fn delete_way_segment(&mut self, way: i64, index: usize) -> Result<Vec<i64>, EditError> {
        self.apply("Delete way segment", |data, ids| {
            let Some(original) = data.way(way).filter(|way| !way.deleted).cloned() else {
                return err(format!("way {way} does not exist or is deleted"));
            };
            let nodes = original.nodes.clone();
            if index + 1 >= nodes.len() {
                return err(format!("segment {index} is not part of way {way}"));
            }
            if nodes.len() < 3 {
                // JOSM deletes the way itself, keeping its nodes.
                mark_deleted(data, Primitive::Way(way));
                return Ok(Vec::new());
            }
            if original.is_closed() {
                // Open the ring: everything after the segment, then the rest.
                let upper = index + 1;
                let mut reordered: Vec<i64> = nodes[upper..nodes.len() - 1].to_vec();
                reordered.extend_from_slice(&nodes[..upper]);
                let target = data.way_mut(way).expect("way checked above");
                target.nodes = reordered;
                target.modified = true;
                return Ok(Vec::new());
            }
            let (first, second) = (nodes[..=index].to_vec(), nodes[index + 1..].to_vec());
            if first.len() < 2 || second.len() < 2 {
                let kept = if first.len() < 2 { second } else { first };
                let target = data.way_mut(way).expect("way checked above");
                target.nodes = kept;
                target.modified = true;
                return Ok(Vec::new());
            }
            // Both parts are real ways: the original keeps the first, a new way
            // takes the second, and relations gain it next to the original.
            let tags = original.tags.clone();
            let new_id = ids.new_way();
            let mut chunk = Way::new(new_id);
            chunk.nodes = second;
            chunk.tags = tags;
            chunk.modified = true;
            data.insert_way(chunk);
            {
                let target = data.way_mut(way).expect("way checked above");
                target.nodes = first;
                target.modified = true;
            }
            for id in data.relations.keys().copied().collect::<Vec<_>>() {
                let relation = data
                    .relations
                    .get_mut(&id)
                    .expect("relation key from the same map");
                if relation.deleted {
                    continue;
                }
                let mut members = Vec::with_capacity(relation.members.len() + 1);
                let mut changed = false;
                for member in &relation.members {
                    members.push(member.clone());
                    if member.kind == "way" && member.id == way {
                        members.push(Member {
                            kind: "way".to_string(),
                            id: new_id,
                            role: member.role.clone(),
                        });
                        changed = true;
                    }
                }
                if changed {
                    relation.members = members;
                    relation.modified = true;
                }
            }
            Ok(vec![new_id])
        })
    }

    pub fn delete(&mut self, primitive: Primitive) -> Result<(), EditError> {
        self.apply("Delete", |data, _| match primitive {
            Primitive::Node(id) => {
                let Some(node) = data.node_mut(id) else {
                    return err(format!("node {id} does not exist"));
                };
                node.deleted = true;
                Ok(())
            }
            Primitive::Way(id) => {
                let Some(way) = data.way_mut(id) else {
                    return err(format!("way {id} does not exist"));
                };
                way.deleted = true;
                way.nodes.clear();
                Ok(())
            }
            Primitive::Relation(id) => {
                let Some(relation) = data.relation_mut(id) else {
                    return err(format!("relation {id} does not exist"));
                };
                relation.deleted = true;
                relation.members.clear();
                Ok(())
            }
        })
    }
}

/// The body of JOSM's `SplitWayCommand.split`: replaces the way with its chunks,
/// keeping the longest chunk on the original id, and rewrites relation members.
fn split_way_in(
    data: &mut DataSet,
    ids: &mut IdGenerator,
    way: i64,
    at_nodes: &[i64],
) -> Result<Vec<i64>, EditError> {
    let original = match data.way(way) {
        Some(way) if !way.deleted => way.clone(),
        Some(_) => return err(format!("way {way} is deleted")),
        None => return err(format!("way {way} does not exist")),
    };
    let chunks = build_split_chunks(&original.nodes, at_nodes)?;
    if chunks.len() < 2 {
        return err("the way cannot be split at the selected nodes");
    }

    // JOSM creates a Way object for every chunk first, then lets the retained chunk
    // reuse the original id. The other new ids stay allocated.
    let mut allocated: Vec<(i64, Vec<i64>)> = Vec::with_capacity(chunks.len());
    for chunk in &chunks {
        allocated.push((ids.new_way(), chunk.clone()));
    }
    let mut keep = 0;
    for (index, (_, nodes)) in allocated.iter().enumerate() {
        if nodes.len() > allocated[keep].1.len() {
            keep = index;
        }
    }
    let chunk_ids: Vec<i64> = allocated
        .iter()
        .enumerate()
        .map(|(index, (id, _))| if index == keep { way } else { *id })
        .collect();
    let relation_updates = split_relation_updates(data, way, &original.nodes, &chunk_ids, keep);

    let mut new_ids = Vec::new();
    for (index, (id, nodes)) in allocated.into_iter().enumerate() {
        if index == keep {
            let target = data.way_mut(way).expect("way checked above");
            target.nodes = nodes;
            target.modified = true;
        } else {
            let mut chunk = Way::new(id);
            chunk.nodes = nodes;
            chunk.tags = original.tags.clone();
            chunk.modified = true;
            data.insert_way(chunk);
            new_ids.push(id);
        }
    }
    for (id, members) in relation_updates {
        if let Some(relation) = data.relation_mut(id) {
            relation.members = members;
            relation.modified = true;
        }
    }
    Ok(new_ids)
}

fn build_split_chunks(nodes: &[i64], at_nodes: &[i64]) -> Result<Vec<Vec<i64>>, EditError> {
    if nodes.is_empty() {
        return err("empty way");
    }
    let mut chunks: Vec<Vec<i64>> = Vec::new();
    let mut current: Vec<i64> = Vec::new();
    for (index, node) in nodes.iter().enumerate() {
        let at_end = current.is_empty() || index + 1 == nodes.len();
        current.push(*node);
        if at_nodes.contains(node) && !at_end {
            chunks.push(current);
            current = vec![*node];
        }
    }
    chunks.push(current);

    // Circular ways: merge the last chunk into the first unless the shared end node was
    // itself selected (JOSM's `buildSplitChunks` special case).
    if chunks.len() >= 2
        && chunks[0].first() == chunks.last().and_then(|chunk| chunk.last())
        && !at_nodes.contains(&chunks[0][0])
    {
        if chunks.len() == 2 {
            return err("you must select two or more nodes to split a circular way");
        }
        let mut last = chunks.pop().expect("at least two chunks");
        last.pop();
        last.extend(chunks[0].iter().copied());
        chunks[0] = last;
    }
    Ok(chunks)
}

/// Joins ways into a single node path, reversing as needed. Mirrors the observable result of
/// `Multipolygon.joinWays` for the simple connected ways used by edit workflows.
pub(crate) fn join_ways(ways: &[Way]) -> Result<Vec<i64>, EditError> {
    let mut ordered: Vec<Way> = ways.to_vec();
    // JOSM sorts old unclosed first, then old closed, new unclosed, new closed.
    ordered.sort_by_key(|way| (way.id < 0, way.is_closed()));

    let mut path = ordered[0].nodes.clone();
    let mut remaining: Vec<Way> = ordered.into_iter().skip(1).collect();
    while !remaining.is_empty() {
        let first = *path.first().expect("non-empty path");
        let last = *path.last().expect("non-empty path");
        let mut attached = false;
        let mut index = 0;
        while index < remaining.len() {
            let nodes = &remaining[index].nodes;
            if nodes.is_empty() {
                index += 1;
                continue;
            }
            let start = *nodes.first().expect("non-empty way");
            let end = *nodes.last().expect("non-empty way");
            if start == last {
                path.extend(nodes.iter().skip(1).copied());
            } else if end == last {
                path.extend(nodes.iter().rev().skip(1).copied());
            } else if end == first {
                let mut prefix: Vec<i64> = nodes.iter().rev().skip(1).copied().collect();
                prefix.extend(path);
                path = prefix;
            } else if start == first {
                let mut prefix: Vec<i64> = nodes.iter().skip(1).rev().copied().collect();
                prefix.extend(path);
                path = prefix;
            } else {
                index += 1;
                continue;
            }
            remaining.remove(index);
            attached = true;
            break;
        }
        if !attached {
            return err("ways cannot be combined into a single line");
        }
    }
    Ok(path)
}

/// Shoelace area of a way's ring in a local plane, longitude scaled by the
/// mean latitude so rings at any latitude compare fairly.
fn ring_area(data: &DataSet, way: &Way) -> f64 {
    let coords: Vec<(f64, f64)> = way
        .nodes
        .iter()
        .filter_map(|id| data.node(*id))
        .map(|node| (node.lon, node.lat))
        .collect();
    if coords.len() < 3 {
        return 0.0;
    }
    let mean_lat = coords.iter().map(|(_, lat)| *lat).sum::<f64>() / coords.len() as f64;
    let scale = mean_lat.to_radians().cos().max(1e-6);
    let mut area = 0.0;
    for index in 0..coords.len() {
        let (x1, y1) = (coords[index].0 * scale, coords[index].1);
        let (x2, y2) = (
            coords[(index + 1) % coords.len()].0 * scale,
            coords[(index + 1) % coords.len()].1,
        );
        area += x1 * y2 - x2 * y1;
    }
    (area / 2.0).abs()
}

/// A point of a ring used to test whether another ring contains it: the
/// midpoint of its first segment (strictly off the vertices).
fn ring_sample_point(data: &DataSet, way: &Way) -> Result<(f64, f64), EditError> {
    let first = way
        .nodes
        .first()
        .and_then(|id| data.node(*id))
        .ok_or_else(|| EditError(format!("way {} has no usable nodes", way.id)))?;
    let second = way
        .nodes
        .get(1)
        .and_then(|id| data.node(*id))
        .ok_or_else(|| EditError(format!("way {} has no usable nodes", way.id)))?;
    Ok((
        (first.lon + second.lon) / 2.0,
        (first.lat + second.lat) / 2.0,
    ))
}

fn ring_contains(data: &DataSet, ring: &Way, point: (f64, f64)) -> bool {
    let coords: Vec<(f64, f64)> = ring
        .nodes
        .iter()
        .filter_map(|id| data.node(*id))
        .map(|node| (node.lon, node.lat))
        .collect();
    point_in_ring(point, &coords)
}

/// Even-odd point-in-polygon test on (x, y) pairs.
fn point_in_ring((px, py): (f64, f64), ring: &[(f64, f64)]) -> bool {
    if ring.len() < 3 {
        return false;
    }
    let mut inside = false;
    let mut j = ring.len() - 1;
    for i in 0..ring.len() {
        let (xi, yi) = ring[i];
        let (xj, yj) = ring[j];
        if (yi > py) != (yj > py) && px < (xj - xi) * (py - yi) / (yj - yi) + xi {
            inside = !inside;
        }
        j = i;
    }
    inside
}

/// The tags a new multipolygon relation gets from its outer ways, following
/// `CreateMultipolygonAction.removeTagsFromWaysIfNeeded`: conflicting values
/// stay on the ways, linear tags are never moved, and the relation keeps
/// `type=multipolygon`.
fn multipolygon_tags(outer: &[Way]) -> Tags {
    let mut values = Tags::new();
    values.put("type", "multipolygon");
    let mut conflicts: Vec<String> = Vec::new();
    for way in outer {
        for (key, value) in way.tags.iter() {
            match values.get(key) {
                None => values.put(key, value),
                Some(current) if current != value => {
                    if !conflicts.iter().any(|known| known == key) {
                        conflicts.push(key.to_owned());
                    }
                }
                Some(_) => {}
            }
        }
    }
    // A key only some outer ways carry would be lost from the others: keep it
    // where it is (JOSM's second pass when multipoly.alltags is off).
    let keys: Vec<String> = values.iter().map(|(key, _)| key.to_owned()).collect();
    for key in keys {
        if key == "type" {
            continue;
        }
        if outer.iter().any(|way| !way.tags.contains_key(&key)) && !conflicts.contains(&key) {
            conflicts.push(key);
        }
    }
    for key in conflicts {
        values.remove(&key);
    }
    for linear in ["barrier", "fence_type", "source"] {
        values.remove(linear);
    }
    if values.get("natural") == Some("coastline") {
        values.remove("natural");
    }
    values
}

/// A local equirectangular plane for even-spacing math: x is longitude scaled
/// by the cosine of the latitude, y is latitude. Exactly invertible per point.
fn planar(lat: f64, lon: f64) -> (f64, f64) {
    (lon * lat.to_radians().cos().max(1e-6), lat)
}

fn from_planar(x: f64, y: f64) -> (f64, f64) {
    (y, x / y.to_radians().cos().max(1e-6))
}

/// EPSG:3857 (spherical Mercator) east/north in meters, the oracle's projection.
fn east_north(lat: f64, lon: f64) -> (f64, f64) {
    (
        lon.to_radians() * EARTH_RADIUS_M,
        (std::f64::consts::FRAC_PI_4 + lat.to_radians() / 2.0)
            .tan()
            .ln()
            * EARTH_RADIUS_M,
    )
}

fn lat_lon(x: f64, y: f64) -> (f64, f64) {
    let lat = (2.0 * (y / EARTH_RADIUS_M).exp().atan() - std::f64::consts::FRAC_PI_2).to_degrees();
    let lon = (x / EARTH_RADIUS_M).to_degrees();
    (lat, lon)
}

/// JOSM `CreateCircleAction.distributeNodes`: apportions the extra nodes to the
/// arcs by angular width, largest remainder first.
fn distribute_circle_nodes(widths: &[f64], nodes_count: usize) -> Vec<usize> {
    let mut count = vec![0; widths.len()];
    let mut remainder = vec![0.0; widths.len()];
    let mut assigned = 0;
    for i in 0..widths.len() {
        let part = widths[i] / 2.0 / std::f64::consts::PI * nodes_count as f64;
        count[i] = part.floor() as usize;
        remainder[i] = part - count[i] as f64;
        assigned += count[i];
    }
    while assigned < nodes_count {
        let mut max = 0;
        for i in 1..widths.len() {
            if remainder[i] > remainder[max] {
                max = i;
            }
        }
        count[max] += 1;
        remainder[max] = 0.0;
        assigned += 1;
    }
    count
}

/// JOSM `Geometry.isClockwise(List<INode>)` on a closed ring of lat/lon pairs.
fn is_clockwise(ring: &[(f64, f64)]) -> bool {
    let count = ring.len();
    if count < 3 || ring[0] != ring[count - 1] {
        return false;
    }
    let mut area2 = 0.0;
    for index in 1..=count {
        let previous = ring[index - 1];
        let current = ring[index % count];
        area2 += previous.1 * current.0;
        area2 -= current.1 * previous.0;
    }
    area2 < 0.0
}

/// JOSM `Geometry.getCenter`: least-squares intersection of the edge bisectors
/// of the points (EastNorth), or `None` when there is no solution.
fn circle_center(points: &[(i64, f64, f64)]) -> Option<(f64, f64)> {
    let nc = points.len();
    if nc < 3 {
        return None;
    }
    let mut a = vec![0.0; nc];
    let mut b = vec![0.0; nc];
    let mut c = vec![0.0; nc];
    for i in 0..nc {
        let (e1, n1) = (points[i].1, points[i].2);
        let (e2, n2) = (points[(i + 1) % nc].1, points[(i + 1) % nc].2);
        a[i] = e1 - e2;
        b[i] = n1 - n2;
        let d = (a[i] * a[i] + b[i] * b[i]).sqrt();
        if d == 0.0 {
            return None;
        }
        a[i] /= d;
        b[i] /= d;
        let (xc, yc) = ((e1 + e2) / 2.0, (n1 + n2) / 2.0);
        c[i] = -(a[i] * xc + b[i] * yc);
    }
    let (mut a11, mut a12, mut a22) = (0.0, 0.0, 0.0);
    let (mut b1, mut b2) = (0.0, 0.0);
    for i in 0..nc {
        a11 += a[i] * a[i];
        a12 += a[i] * b[i];
        a22 += b[i] * b[i];
        b1 -= a[i] * c[i];
        b2 -= b[i] * c[i];
    }
    let det = a11 * a22 - a12 * a12;
    if det.abs() < 1e-5 {
        return None;
    }
    let inv11 = a22 / det;
    let inv12 = -a12 / det;
    let inv22 = a11 / det;
    Some((inv11 * b1 + inv12 * b2, inv12 * b1 + inv22 * b2))
}

const EARTH_RADIUS_M: f64 = 6_378_137.0;

/// Great-circle distance in meters.
fn haversine_m(a: (f64, f64), b: (f64, f64)) -> f64 {
    let (lat1, lon1) = (a.0.to_radians(), a.1.to_radians());
    let (lat2, lon2) = (b.0.to_radians(), b.1.to_radians());
    let dlat = lat2 - lat1;
    let dlon = lon2 - lon1;
    let h = (dlat / 2.0).sin().powi(2) + lat1.cos() * lat2.cos() * (dlon / 2.0).sin().powi(2);
    2.0 * EARTH_RADIUS_M * h.sqrt().asin()
}

fn bearing(a: (f64, f64), b: (f64, f64)) -> f64 {
    let lat1 = a.0.to_radians();
    let lat2 = b.0.to_radians();
    let dlon = (b.1 - a.1).to_radians();
    (dlon.sin() * lat2.cos()).atan2(lat1.cos() * lat2.sin() - lat1.sin() * lat2.cos() * dlon.cos())
}

/// Distance in meters from `p` to the great-circle segment `a`-`b`
/// (JOSM's `xtd`/`dist` split of `SimplifyWayAction`).
fn point_segment_distance_m(a: (f64, f64), b: (f64, f64), p: (f64, f64)) -> f64 {
    let d13 = haversine_m(a, p) / EARTH_RADIUS_M;
    let d12 = haversine_m(a, b) / EARTH_RADIUS_M;
    if d12 < 1e-15 {
        return d13 * EARTH_RADIUS_M;
    }
    let theta13 = bearing(a, p);
    let theta12 = bearing(a, b);
    let dxt = (d13.sin() * (theta13 - theta12).sin()).asin();
    let dat = (d13.cos() / dxt.cos()).acos();
    if dat < 0.0 {
        d13 * EARTH_RADIUS_M
    } else if dat > d12 {
        haversine_m(b, p)
    } else {
        dxt.abs() * EARTH_RADIUS_M
    }
}

/// The closest point to `p` on the segment `a`-`b`, and its distance in
/// metres. A local equirectangular plane around `a` is accurate for the few
/// metres an `insert_node` may be from the way.
fn closest_on_segment_m(a: (f64, f64), b: (f64, f64), p: (f64, f64)) -> ((f64, f64), f64) {
    let cos_lat = a.0.to_radians().cos().abs().max(1e-6);
    let to_plane = |lat: f64, lon: f64| ((lon - a.1) * cos_lat, lat - a.0);
    let (bx, by) = to_plane(b.0, b.1);
    let (px, py) = to_plane(p.0, p.1);
    let len_sq = bx * bx + by * by;
    let t = if len_sq <= f64::EPSILON {
        0.0
    } else {
        ((px * bx + py * by) / len_sq).clamp(0.0, 1.0)
    };
    let (x, y) = (bx * t, by * t);
    let metres_per_degree = EARTH_RADIUS_M.to_radians();
    (
        (a.0 + y, a.1 + x / cos_lat),
        ((px - x).powi(2) + (py - y).powi(2)).sqrt() * metres_per_degree,
    )
}

/// One way's simplified node list (JOSM `SimplifyWayAction.createSimplifyCommand`).
fn simplify_nodes(data: &DataSet, way: &Way, threshold: f64) -> Vec<i64> {
    let multiple: Vec<i64> = {
        let mut seen = Vec::new();
        let mut repeated = Vec::new();
        for node in &way.nodes {
            if seen.contains(node) {
                if !repeated.contains(node) {
                    repeated.push(*node);
                }
            } else {
                seen.push(*node);
            }
        }
        repeated
    };
    let required = |node: i64| -> bool {
        if data
            .node(node)
            .is_some_and(|candidate| !candidate.tags.is_empty())
        {
            return true;
        }
        if multiple.contains(&node) {
            let mut frequency = way.nodes.iter().filter(|id| **id == node).count();
            if way.nodes.first() == Some(&node) && way.nodes.last() == Some(&node) {
                frequency -= 1;
            }
            if frequency > 1 {
                return true;
            }
        }
        data.ways
            .values()
            .any(|parent| !parent.deleted && parent.id != way.id && parent.nodes.contains(&node))
            || data.relations.values().any(|relation| {
                !relation.deleted
                    && relation
                        .members
                        .iter()
                        .any(|member| member.kind == "node" && member.id == node)
            })
    };

    let mut simplified = Vec::with_capacity(way.nodes.len());
    let mut lower = 0;
    let mut index = 0;
    while index < way.nodes.len() {
        if required(way.nodes[index]) {
            simplified.push(way.nodes[index]);
            index += 1;
            lower += 1;
            continue;
        }
        index += 1;
        while index < way.nodes.len() && !required(way.nodes[index]) {
            index += 1;
        }
        douglas_peucker(
            data,
            &way.nodes,
            lower,
            (index).min(way.nodes.len() - 1),
            threshold,
            &mut simplified,
        );
        lower = index;
        index += 1;
    }

    // A closed way's first node is also its last: simplify it like any node.
    if simplified.len() > 3 && simplified.first() == simplified.last() && !required(simplified[0]) {
        let triangle = [
            simplified[simplified.len() - 2],
            simplified[0],
            simplified[1],
        ];
        let mut kept = Vec::new();
        douglas_peucker(data, &triangle, 0, 2, threshold, &mut kept);
        if !kept.contains(&triangle[1]) {
            simplified.remove(0);
            let first = simplified[0];
            let last = simplified.len() - 1;
            simplified[last] = first;
        }
    }
    simplified
}

fn douglas_peucker(
    data: &DataSet,
    nodes: &[i64],
    from: usize,
    to: usize,
    threshold: f64,
    out: &mut Vec<i64>,
) {
    let (Some(from_node), Some(to_node)) = (data.node(nodes[from]), data.node(nodes[to])) else {
        return;
    };
    let a = (from_node.lat, from_node.lon);
    let b = (to_node.lat, to_node.lon);
    let mut farthest = None;
    let mut max_distance = 0.0;
    for (index, &node_id) in nodes.iter().enumerate().take(to).skip(from + 1) {
        let Some(node) = data.node(node_id) else {
            continue;
        };
        let distance = point_segment_distance_m(a, b, (node.lat, node.lon));
        if distance > max_distance {
            max_distance = distance;
            farthest = Some(index);
        }
    }
    match farthest {
        Some(index) if max_distance >= threshold => {
            douglas_peucker(data, nodes, from, index, threshold, out);
            douglas_peucker(data, nodes, index, to, threshold, out);
        }
        _ => {
            if out.last() != Some(&nodes[from]) {
                out.push(nodes[from]);
            }
            if from != to && out.last() != Some(&nodes[to]) {
                out.push(nodes[to]);
            }
        }
    }
}

fn union_tags(ways: &[Way]) -> Vec<(&str, &str)> {
    let tags: Vec<&Tags> = ways.iter().map(|way| &way.tags).collect();
    union_tags_refs(&tags)
}

/// True when a key has different values in the tag sets that contain it. JOSM's combine/merge
/// resolver only builds commands when the whole tag model is resolved; in headless runs an
/// unresolved tag conflict means no tag *and no relation* commands.
fn tags_conflict(tags: &[&Tags]) -> bool {
    let mut keys: Vec<&str> = Vec::new();
    for set in tags {
        for (key, _) in set.iter() {
            if !keys.contains(&key) {
                keys.push(key);
            }
        }
    }
    for key in keys {
        let mut value: Option<&str> = None;
        for set in tags {
            if let Some(candidate) = set.get(key) {
                match value {
                    None => value = Some(candidate),
                    Some(current) if current != candidate => return true,
                    Some(_) => {}
                }
            }
        }
    }
    false
}

// ---------------------------------------------------------------------------
// Reverse-way tag correction (JOSM ReverseWayTagCorrector)
// ---------------------------------------------------------------------------

struct TagCorrection {
    old_key: String,
    new_key: String,
    new_value: String,
}

fn tag_corrections(tags: &Tags) -> Vec<TagCorrection> {
    let mut corrections = Vec::new();
    for (key, value) in tags.iter() {
        let (new_key, new_value) = switch_tag(key, value);
        let mut needs_correction = key != new_key;
        // A correction that would only duplicate an existing tag is skipped.
        if let Some(existing) = tags.get(&new_key)
            && existing == new_value
        {
            needs_correction = false;
        }
        if value != new_value {
            needs_correction = true;
        }
        if needs_correction {
            corrections.push(TagCorrection {
                old_key: key.to_string(),
                new_key,
                new_value,
            });
        }
    }
    corrections
}

fn apply_tag_corrections(tags: &mut Tags, corrections: &[TagCorrection]) {
    let mut keys_changed: Vec<String> = Vec::new();
    let mut tag_map: Vec<(String, Option<String>)> = Vec::new();
    for correction in corrections {
        if correction.old_key != correction.new_key && !keys_changed.contains(&correction.old_key) {
            tag_map.push((correction.old_key.clone(), None));
        }
        tag_map.push((
            correction.new_key.clone(),
            Some(correction.new_value.clone()),
        ));
        keys_changed.push(correction.new_key.clone());
    }
    for (key, value) in tag_map {
        match value {
            Some(value) => tags.put(key, value),
            None => {
                tags.remove(&key);
            }
        }
    }
}

/// JOSM's `TagSwitcher.apply`: the corrected `(key, value)` for one tag.
fn switch_tag(key: &str, value: &str) -> (String, String) {
    let mut new_key = key.to_string();
    let mut new_value = value.to_string();
    if key.starts_with("oneway") || key.ends_with("oneway") {
        if is_reversed_value(value) {
            new_value = "yes".to_string();
        } else if is_true_value(value) {
            new_value = "-1".to_string();
        }
        new_key = combined_switchers(key);
    } else if key.starts_with("incline") || key.ends_with("incline") {
        new_value = string_switcher(value, "up", "down");
        if new_value == value {
            new_value = invert_number(value);
        }
    } else if key.starts_with("direction") || key.ends_with("direction") {
        new_value = combined_switchers(value);
    } else if key.ends_with(":forward") || key.ends_with(":backward") {
        new_key = string_switcher(key, "forward", "backward");
    } else if !ignored_key(key) {
        new_key = combined_switchers(key);
        new_value = combined_switchers(value);
    }
    (new_key, new_value)
}

fn is_reversed_value(value: &str) -> bool {
    osm_utils_rs::port::is_reversed(value.to_string()).unwrap_or(false)
}

fn is_true_value(value: &str) -> bool {
    osm_utils_rs::port::is_true(value.to_string()).unwrap_or(false)
}

/// JOSM's `StringSwitcher`: swaps `a`/`b` in a separator-delimited token, case-insensitively,
/// keeping the rest of the text.
fn string_switcher(text: &str, a: &str, b: &str) -> String {
    let bytes = text.as_bytes();
    let mut best: Option<(usize, usize, bool)> = None;
    for start in 0..=bytes.len() {
        if !text.is_char_boundary(start) {
            continue;
        }
        for (token, matched_a) in [(a, true), (b, false)] {
            let end = start + token.len();
            if end > bytes.len()
                || !text.is_char_boundary(end)
                || !text[start..end].eq_ignore_ascii_case(token)
            {
                continue;
            }
            let before_ok = start == 0 || matches!(bytes[start - 1], b':' | b'_');
            let after_ok = end == bytes.len() || matches!(bytes[end], b':' | b'_');
            if before_ok && after_ok {
                best = Some((start, end, matched_a));
            }
        }
    }
    match best {
        Some((start, end, matched_a)) => {
            let replacement = if matched_a { b } else { a };
            format!("{}{}{}", &text[..start], replacement, &text[end..])
        }
        None => text.to_string(),
    }
}

/// JOSM's `COMBINED_SWITCHERS`: the first switcher that changes the text wins.
fn combined_switchers(text: &str) -> String {
    for (a, b) in [
        ("left", "right"),
        ("forwards", "backwards"),
        ("forward", "backward"),
        ("up", "down"),
    ] {
        let switched = string_switcher(text, a, b);
        if switched != text {
            return switched;
        }
    }
    text.to_string()
}

/// JOSM's `invertNumber`: flips the sign of a numeric prefix and keeps the unit suffix.
fn invert_number(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut index = 0;
    let mut sign = "";
    if index < bytes.len() && (bytes[index] == b'+' || bytes[index] == b'-') {
        sign = &value[index..index + 1];
        index += 1;
    }
    let number_start = index;
    let mut seen_separator = false;
    while index < bytes.len() {
        match bytes[index] {
            b'0'..=b'9' => index += 1,
            b',' | b'.' if !seen_separator => {
                seen_separator = true;
                index += 1;
            }
            _ => break,
        }
    }
    let number = &value[number_start..index];
    let symbol = &value[index..];
    if number.is_empty() || !number.bytes().any(|b| b.is_ascii_digit()) {
        return value.to_string();
    }
    let fixed = number.replace(',', ".");
    let mut parse_text = fixed.clone();
    if parse_text.starts_with('.') {
        parse_text.insert(0, '0');
    }
    if parse_text.ends_with('.') {
        parse_text.push('0');
    }
    let Ok(parsed) = parse_text.parse::<f64>() else {
        return value.to_string();
    };
    let flipped = if sign == "-" { "" } else { "-" };
    if parsed != 0.0 {
        format!("{flipped}{fixed}{symbol}")
    } else {
        format!("{fixed}{symbol}")
    }
}

/// Keys whose values are metadata rather than direction-dependent semantics. Mirrors
/// `ReverseWayTagCorrector.IGNORED_KEYS` (the uninteresting/discardable tag sets plus names).
fn ignored_key(key: &str) -> bool {
    const EXACT: &[&str] = &["tiger:county", "turn:lanes", "change:lanes", "placement"];
    let lower = key.to_ascii_lowercase();
    if EXACT.contains(&lower.as_str()) {
        return true;
    }
    const TOKENS: &[&str] = &[
        "source",
        "comment",
        "import",
        "watch",
        "description",
        "attribution",
        "gpx",
        "created_by",
        "current_id",
        "fid",
        "odbl",
        "note",
        "fixme",
        "name",
        "ref",
        "tiger:county",
        "tiger:source",
        "tiger:separated",
        "tiger:tlid",
        "tiger:upload_uuid",
        "import_uuid",
    ];
    let tokens: Vec<&str> = lower.split([':', '_']).collect();
    TOKENS.iter().any(|ignored| {
        let ignored = ignored.to_ascii_lowercase();
        lower == ignored || tokens.contains(&ignored.as_str())
    })
}

// ---------------------------------------------------------------------------
// Relation membership resolution (split / combine / merge)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum Direction {
    Forwards,
    Backwards,
    Unknown,
    Irrelevant,
}

impl Direction {
    fn merge(self, other: Direction) -> Direction {
        if self == other {
            return self;
        }
        if self == Direction::Irrelevant
            || other == Direction::Irrelevant
            || (self == Direction::Forwards && other == Direction::Backwards)
            || (other == Direction::Forwards && self == Direction::Backwards)
        {
            return Direction::Irrelevant;
        }
        if self == Direction::Unknown {
            return other;
        }
        if other == Direction::Unknown {
            return self;
        }
        Direction::Unknown
    }
}

fn way_endpoints(data: &DataSet, member: &Member) -> Option<(i64, i64)> {
    if member.kind != "way" {
        return None;
    }
    let way = data.way(member.id)?;
    if way.deleted || way.nodes.is_empty() {
        return None;
    }
    Some((*way.nodes.first()?, *way.nodes.last()?))
}

fn is_ordered_relation(relation: &Relation) -> bool {
    matches!(
        relation.tags.get("type"),
        Some("route") | Some("multipolygon") | Some("boundary")
    )
}

/// JOSM's `SplitWayCommand` direction detection for one occurrence of the split way.
fn split_direction(
    data: &DataSet,
    relation: &Relation,
    index: usize,
    way_first: i64,
    way_last: i64,
    ordered: bool,
) -> Direction {
    if way_first == way_last {
        return Direction::Irrelevant;
    }
    let mut direction = Direction::Unknown;
    if ordered {
        if index > 0
            && let Some((first, last)) = way_endpoints(data, &relation.members[index - 1])
        {
            if last == way_first || first == way_first {
                direction = direction.merge(Direction::Forwards);
            } else if first == way_last || last == way_last {
                direction = direction.merge(Direction::Backwards);
            }
        }
        if index + 1 < relation.members.len()
            && let Some((first, last)) = way_endpoints(data, &relation.members[index + 1])
        {
            if last == way_first || first == way_first {
                direction = direction.merge(Direction::Backwards);
            } else if first == way_last || last == way_last {
                direction = direction.merge(Direction::Forwards);
            }
        }
        if direction == Direction::Unknown {
            // No neighbour told us the order and no member is missing: order is irrelevant.
            direction = Direction::Irrelevant;
        }
    } else {
        let mut k = 1;
        while index >= k || index + k < relation.members.len() {
            if index >= k
                && let Some((first, last)) = way_endpoints(data, &relation.members[index - k])
            {
                if last == way_first || first == way_first {
                    direction = direction.merge(Direction::Forwards);
                } else if first == way_last || last == way_last {
                    direction = direction.merge(Direction::Backwards);
                }
                break;
            }
            if index + k < relation.members.len()
                && let Some((first, last)) = way_endpoints(data, &relation.members[index + k])
            {
                if last == way_first || first == way_first {
                    direction = direction.merge(Direction::Backwards);
                } else if first == way_last || last == way_last {
                    direction = direction.merge(Direction::Forwards);
                }
                break;
            }
            k += 1;
        }
    }
    direction
}

/// Rewrites relation members around a split way, mirroring `SplitWayCommand.addSortedWays`:
/// the chunks before the retained one are inserted before it (after it when the relation
/// runs backwards), the chunks after it after it (before it when backwards).
fn split_relation_updates(
    data: &DataSet,
    way: i64,
    way_nodes: &[i64],
    chunk_ids: &[i64],
    keep: usize,
) -> Vec<(i64, Vec<Member>)> {
    let (Some(&first), Some(&last)) = (way_nodes.first(), way_nodes.last()) else {
        return Vec::new();
    };
    let mut updates = Vec::new();
    for relation in data.relations.values() {
        if relation.deleted
            || !relation
                .members
                .iter()
                .any(|m| m.kind == "way" && m.id == way)
        {
            continue;
        }
        let ordered = is_ordered_relation(relation);
        let mut members = relation.members.clone();
        let mut changed = false;
        for (index, member) in relation.members.iter().enumerate() {
            if member.kind != "way" || member.id != way {
                continue;
            }
            let direction = split_direction(data, relation, index, first, last, ordered);
            if direction == Direction::Unknown {
                // JOSM would try to download missing relation members; no fixture needs that.
                continue;
            }
            let reverse = direction == Direction::Backwards;
            let mut j = index;
            for id in &chunk_ids[..keep] {
                let inserted = Member {
                    kind: "way".to_string(),
                    id: *id,
                    role: member.role.clone(),
                };
                j += 1;
                if reverse {
                    members.insert(index + 1, inserted);
                } else {
                    members.insert(j - 1, inserted);
                }
            }
            for id in &chunk_ids[keep + 1..] {
                let inserted = Member {
                    kind: "way".to_string(),
                    id: *id,
                    role: member.role.clone(),
                };
                j += 1;
                if reverse {
                    members.insert(index, inserted);
                } else {
                    members.insert(j, inserted);
                }
            }
            changed = true;
        }
        if changed && members != relation.members {
            updates.push((relation.id, members));
        }
    }
    updates
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Decision {
    Keep,
    Remove,
    Undecided,
}

struct RelationDecisions {
    relation: i64,
    /// (member index, original primitive id, role, decision)
    decisions: Vec<(usize, i64, String, Decision)>,
}

/// JOSM's `CombinePrimitiveResolverDialog` relation membership resolution for combine/merge.
///
/// `node_special` covers its merge-specific shortcut: when only one of the merged nodes is
/// referenced anywhere, every member is kept. A single undecided decision leaves the whole
/// relation model unresolved, and headless JOSM then applies no relation command at all:
/// `None` says so, so a validator fix can be skipped instead of deleting a member.
fn relation_updates(
    data: &DataSet,
    kind: &str,
    primitive_ids: &[i64],
    target: i64,
    node_special: bool,
    tags_resolved: bool,
) -> Option<Vec<(i64, Vec<Member>)>> {
    if !tags_resolved {
        return None;
    }
    let mut primitives: Vec<i64> = Vec::new();
    for id in primitive_ids {
        if !primitives.contains(id) {
            primitives.push(*id);
        }
    }
    let mut relations: Vec<RelationDecisions> = Vec::new();
    for relation in data.relations.values() {
        if relation.deleted {
            continue;
        }
        let mut decisions = Vec::new();
        for (index, member) in relation.members.iter().enumerate() {
            if member.kind == kind && primitives.contains(&member.id) {
                decisions.push((index, member.id, member.role.clone(), Decision::Undecided));
            }
        }
        if !decisions.is_empty() {
            relations.push(RelationDecisions {
                relation: relation.id,
                decisions,
            });
        }
    }
    if relations.is_empty() {
        return Some(Vec::new());
    }

    let mut referenced: Vec<i64> = Vec::new();
    for relation in &relations {
        for decision in &relation.decisions {
            if !referenced.contains(&decision.1) {
                referenced.push(decision.1);
            }
        }
    }
    if node_special && referenced.len() == 1 {
        for relation in &mut relations {
            for decision in &mut relation.decisions {
                decision.3 = Decision::Keep;
            }
        }
    } else {
        for relation in &mut relations {
            // Decisions grouped by primitive in first-appearance order.
            let mut groups: Vec<(i64, Vec<usize>)> = Vec::new();
            for (index, decision) in relation.decisions.iter().enumerate() {
                match groups.iter_mut().find(|(id, _)| *id == decision.1) {
                    Some((_, list)) => list.push(index),
                    None => groups.push((decision.1, vec![index])),
                }
            }
            if !primitives
                .iter()
                .all(|id| groups.iter().any(|(group_id, _)| group_id == id))
            {
                continue;
            }
            let mut round = 0;
            while groups.iter().all(|(_, list)| round < list.len()) {
                let picked: Vec<usize> = groups.iter().map(|(_, list)| list[round]).collect();
                let role = relation.decisions[picked[0]].2.clone();
                let same_role = picked
                    .iter()
                    .all(|index| relation.decisions[*index].2 == role);
                let mut positions: Vec<usize> = picked
                    .iter()
                    .map(|index| relation.decisions[*index].0)
                    .collect();
                positions.sort_unstable();
                let consecutive = positions.windows(2).all(|pair| pair[0] + 1 == pair[1]);
                if same_role && consecutive {
                    relation.decisions[picked[0]].3 = Decision::Keep;
                    for index in &picked[1..] {
                        relation.decisions[*index].3 = Decision::Remove;
                    }
                }
                round += 1;
            }
        }
    }

    if relations.iter().any(|relation| {
        relation
            .decisions
            .iter()
            .any(|d| d.3 == Decision::Undecided)
    }) {
        return None;
    }

    let mut updates = Vec::new();
    for relation in relations {
        let Some(original) = data.relation(relation.relation) else {
            continue;
        };
        let mut members = Vec::new();
        let mut changed = false;
        for (index, member) in original.members.iter().enumerate() {
            match relation
                .decisions
                .iter()
                .find(|decision| decision.0 == index)
            {
                None => members.push(member.clone()),
                Some((_, _, role, Decision::Keep)) => {
                    let replacement = Member {
                        kind: kind.to_string(),
                        id: target,
                        role: role.clone(),
                    };
                    if replacement != *member {
                        changed = true;
                    }
                    members.push(replacement);
                }
                Some((_, _, _, Decision::Remove)) => changed = true,
                Some(_) => {}
            }
        }
        if changed {
            updates.push((relation.relation, members));
        }
    }
    Some(updates)
}

fn union_tags_generic(tags: &[Tags]) -> Vec<(&str, &str)> {
    let refs: Vec<&Tags> = tags.iter().collect();
    union_tags_refs(&refs)
}

/// Keys whose values agree across every tag set that contains the key. JOSM's
/// `CombinePrimitiveResolverDialog.launchIfNecessary` only builds tag commands when the whole
/// tag model is resolved; in headless runs a single conflicting key means no tag changes at
/// all, so the target keeps its own tags and no unique keys are copied.
fn union_tags_refs<'a>(tags: &[&'a Tags]) -> Vec<(&'a str, &'a str)> {
    let mut keys: Vec<&str> = Vec::new();
    for set in tags {
        for (key, _) in set.iter() {
            if !keys.contains(&key) {
                keys.push(key);
            }
        }
    }
    let mut out = Vec::new();
    for key in keys {
        let mut value: Option<&str> = None;
        for set in tags {
            if let Some(candidate) = set.get(key) {
                match value {
                    None => value = Some(candidate),
                    Some(current) if current != candidate => return Vec::new(),
                    Some(_) => {}
                }
            }
        }
        if let Some(value) = value {
            out.push((key, value));
        }
    }
    out
}

impl Editor {
    /// Merges a downloaded data set into the document as one undoable
    /// command. Unmodified local primitives take the server's version; local
    /// primitives with unsaved edits (or pending deletions) are kept and
    /// reported.
    pub fn merge_download(&mut self, download: &DataSet) -> Result<MergeReport, EditError> {
        self.apply("Download from OSM", |data, _| {
            let mut report = MergeReport::default();
            for (id, node) in &download.nodes {
                match data.node(*id) {
                    Some(local) if local.modified || local.deleted => {
                        report.kept_local.push(Primitive::Node(*id));
                    }
                    Some(_) => {
                        data.insert_node(node.clone());
                        report.updated += 1;
                    }
                    None => {
                        data.insert_node(node.clone());
                        report.added += 1;
                    }
                }
            }
            for (id, way) in &download.ways {
                match data.way(*id) {
                    Some(local) if local.modified || local.deleted => {
                        report.kept_local.push(Primitive::Way(*id));
                    }
                    Some(_) => {
                        data.insert_way(way.clone());
                        report.updated += 1;
                    }
                    None => {
                        data.insert_way(way.clone());
                        report.added += 1;
                    }
                }
            }
            for (id, relation) in &download.relations {
                match data.relation(*id) {
                    Some(local) if local.modified || local.deleted => {
                        report.kept_local.push(Primitive::Relation(*id));
                    }
                    Some(_) => {
                        data.insert_relation(relation.clone());
                        report.updated += 1;
                    }
                    None => {
                        data.insert_relation(relation.clone());
                        report.added += 1;
                    }
                }
            }
            Ok(report)
        })
    }

    /// Merges another data layer into the document, following JOSM's
    /// `DataSetMerger` (the engine behind Merge layer). Primitives with the
    /// same id follow JOSM's version/modified/deleted rules; unsaved
    /// primitives get fresh ids, or match an equal unsaved target one; merged
    /// ways and relations have their references rewritten. One undoable
    /// command. Conflicting primitives keep the target version and are
    /// reported.
    pub fn merge_layer(&mut self, source: &DataSet) -> Result<MergeLayerReport, EditError> {
        self.apply("Merge layer", |data, ids| merge_data(data, ids, source))
    }

    /// Removes the given primitives from every relation that still contains
    /// them, keeping the primitives themselves. One undoable command; returns
    /// how many memberships were removed. JOSM's
    /// `PropertiesMembershipChoiceDialog` "remove from relation" choice.
    pub fn detach_from_relations(&mut self, primitives: &[Primitive]) -> Result<usize, EditError> {
        if primitives.is_empty() {
            return err("no primitives to detach");
        }
        self.apply("Remove from relations", |data, _| {
            let mut removed = 0;
            let relations: Vec<i64> = data.relation_ids().collect();
            for id in relations {
                let Some(relation) = data.relation_mut(id).filter(|relation| !relation.deleted)
                else {
                    continue;
                };
                let before = relation.members.len();
                relation.members.retain(|member| {
                    let primitive = match member.kind.as_str() {
                        "way" => Primitive::Way(member.id),
                        "relation" => Primitive::Relation(member.id),
                        _ => Primitive::Node(member.id),
                    };
                    !primitives.contains(&primitive)
                });
                if relation.members.len() != before {
                    removed += before - relation.members.len();
                    relation.modified = true;
                }
            }
            Ok(removed)
        })
    }

    /// JOSM's `PurgeAction`: removes every deleted primitive (tombstone) from
    /// the data set for good. One undoable command; returns how many
    /// primitives were removed.
    pub fn purge(&mut self) -> Result<usize, EditError> {
        self.apply("Purge", |data, _| {
            let before = data
                .node_ids()
                .filter(|id| data.node(*id).is_some_and(|node| node.deleted))
                .count()
                + data
                    .way_ids()
                    .filter(|id| data.way(*id).is_some_and(|way| way.deleted))
                    .count()
                + data
                    .relation_ids()
                    .filter(|id| data.relation(*id).is_some_and(|relation| relation.deleted))
                    .count();
            data.purge_deleted();
            Ok(before)
        })
    }

    /// Applies the server's diffResult after a successful upload: new
    /// primitives take their server ids (references are remapped), every
    /// uploaded primitive takes its new version, modifications are cleared
    /// and deleted primitives are purged. One undoable command.
    pub fn apply_upload(
        &mut self,
        result: &crate::api::gui::DiffResult,
    ) -> Result<usize, EditError> {
        use crate::api::gui::PrimitiveKind;
        self.apply("Upload to OSM", |data, _| {
            let mut renames: Vec<(PrimitiveKind, i64, i64)> = Vec::new();
            for entry in &result.entries {
                match entry.kind {
                    PrimitiveKind::Node => {
                        if let Some(mut node) = data.nodes.remove(&entry.old_id) {
                            if entry.old_id < 0 {
                                renames.push((PrimitiveKind::Node, entry.old_id, entry.new_id));
                            }
                            node.id = entry.new_id;
                            node.meta.version = entry.new_version;
                            node.modified = false;
                            data.insert_node(node);
                        }
                    }
                    PrimitiveKind::Way => {
                        if let Some(mut way) = data.ways.remove(&entry.old_id) {
                            if entry.old_id < 0 {
                                renames.push((PrimitiveKind::Way, entry.old_id, entry.new_id));
                            }
                            way.id = entry.new_id;
                            way.meta.version = entry.new_version;
                            way.modified = false;
                            data.insert_way(way);
                        }
                    }
                    PrimitiveKind::Relation => {
                        if let Some(mut relation) = data.relations.remove(&entry.old_id) {
                            if entry.old_id < 0 {
                                renames.push((PrimitiveKind::Relation, entry.old_id, entry.new_id));
                            }
                            relation.id = entry.new_id;
                            relation.meta.version = entry.new_version;
                            relation.modified = false;
                            data.insert_relation(relation);
                        }
                    }
                }
            }
            for (kind, old, new) in renames {
                match kind {
                    PrimitiveKind::Node => {
                        for id in data.ways.keys().copied().collect::<Vec<_>>() {
                            let way = data.ways.get_mut(&id).expect("way key from the same map");
                            for node in &mut way.nodes {
                                if *node == old {
                                    *node = new;
                                }
                            }
                        }
                        for id in data.relations.keys().copied().collect::<Vec<_>>() {
                            let relation = data
                                .relations
                                .get_mut(&id)
                                .expect("relation key from the same map");
                            for member in &mut relation.members {
                                if member.kind == "node" && member.id == old {
                                    member.id = new;
                                }
                            }
                        }
                    }
                    PrimitiveKind::Way => {
                        for id in data.relations.keys().copied().collect::<Vec<_>>() {
                            let relation = data
                                .relations
                                .get_mut(&id)
                                .expect("relation key from the same map");
                            for member in &mut relation.members {
                                if member.kind == "way" && member.id == old {
                                    member.id = new;
                                }
                            }
                        }
                    }
                    PrimitiveKind::Relation => {
                        for id in data.relations.keys().copied().collect::<Vec<_>>() {
                            let relation = data
                                .relations
                                .get_mut(&id)
                                .expect("relation key from the same map");
                            for member in &mut relation.members {
                                if member.kind == "relation" && member.id == old {
                                    member.id = new;
                                }
                            }
                        }
                    }
                }
            }
            for id in data.nodes.keys().copied().collect::<Vec<_>>() {
                data.nodes.get_mut(&id).expect("node key").modified = false;
            }
            for id in data.ways.keys().copied().collect::<Vec<_>>() {
                data.ways.get_mut(&id).expect("way key").modified = false;
            }
            for id in data.relations.keys().copied().collect::<Vec<_>>() {
                data.relations.get_mut(&id).expect("relation key").modified = false;
            }
            data.retain_nodes(|node| !node.deleted);
            data.retain_ways(|way| !way.deleted);
            data.retain_relations(|relation| !relation.deleted);
            Ok(result.entries.len())
        })
    }

    /// Conflict resolution "keep mine": keep the local content but adopt the
    /// server's version so the next upload succeeds. One undoable command.
    pub fn adopt_server_version(
        &mut self,
        primitive: Primitive,
        version: u32,
    ) -> Result<(), EditError> {
        self.apply("Keep my version", |data, _| {
            match primitive {
                Primitive::Node(id) => {
                    let node = data
                        .node_mut(id)
                        .ok_or_else(|| EditError(format!("node {id} does not exist")))?;
                    node.meta.version = version;
                }
                Primitive::Way(id) => {
                    let way = data
                        .way_mut(id)
                        .ok_or_else(|| EditError(format!("way {id} does not exist")))?;
                    way.meta.version = version;
                }
                Primitive::Relation(id) => {
                    let relation = data
                        .relation_mut(id)
                        .ok_or_else(|| EditError(format!("relation {id} does not exist")))?;
                    relation.meta.version = version;
                }
            }
            Ok(())
        })
    }

    /// Conflict resolution "keep theirs": replace the local primitive with
    /// the server's downloaded state (or remove it when the server has no
    /// live copy). References to a removed primitive are detached. One
    /// undoable command.
    pub fn replace_with_server(
        &mut self,
        primitive: Primitive,
        server: &DataSet,
    ) -> Result<(), EditError> {
        self.apply("Keep server version", |data, _| {
            // Only a primitive the server no longer has is detached from its
            // referrers; a replaced one keeps the same id.
            match primitive {
                Primitive::Node(id) => {
                    if !server.node(id).is_some_and(|node| !node.deleted) {
                        data.nodes.remove(&id);
                        for way_id in data.ways.keys().copied().collect::<Vec<_>>() {
                            let way = data
                                .ways
                                .get_mut(&way_id)
                                .expect("way key from the same map");
                            way.nodes.retain(|node| *node != id);
                        }
                    }
                }
                Primitive::Way(id) => {
                    if !server.way(id).is_some_and(|way| !way.deleted) {
                        data.ways.remove(&id);
                        for relation_id in data.relations.keys().copied().collect::<Vec<_>>() {
                            let relation = data
                                .relations
                                .get_mut(&relation_id)
                                .expect("relation key from the same map");
                            relation
                                .members
                                .retain(|member| member.id != id || member.kind != "way");
                        }
                    }
                }
                Primitive::Relation(id) => {
                    if !server
                        .relation(id)
                        .is_some_and(|relation| !relation.deleted)
                    {
                        data.relations.remove(&id);
                        for relation_id in data.relations.keys().copied().collect::<Vec<_>>() {
                            let relation = data
                                .relations
                                .get_mut(&relation_id)
                                .expect("relation key from the same map");
                            relation
                                .members
                                .retain(|member| member.id != id || member.kind != "relation");
                        }
                    }
                }
            }
            for node in server.nodes.values() {
                data.insert_node(node.clone());
            }
            for way in server.ways.values() {
                data.insert_way(way.clone());
            }
            for relation in server.relations.values() {
                data.insert_relation(relation.clone());
            }
            Ok(())
        })
    }

    /// Conflict resolution with a merged version: `resolved` carries the
    /// target primitive with the tags, position, node list or members the user
    /// picked (already at the server version), plus the referenced primitives
    /// the local data may lack. Missing references are brought in; without the
    /// target primitive it is removed and its referrers are detached. One
    /// undoable command.
    pub fn resolve_primitive(
        &mut self,
        primitive: Primitive,
        resolved: &DataSet,
    ) -> Result<(), EditError> {
        self.apply("Resolve conflict", |data, _| {
            match primitive {
                Primitive::Node(id) => match resolved.node(id) {
                    Some(node) => data.insert_node(node.clone()),
                    None => {
                        data.nodes.remove(&id);
                        for way_id in data.ways.keys().copied().collect::<Vec<_>>() {
                            let way = data
                                .ways
                                .get_mut(&way_id)
                                .expect("way key from the same map");
                            way.nodes.retain(|node| *node != id);
                        }
                        for relation_id in data.relations.keys().copied().collect::<Vec<_>>() {
                            let relation = data
                                .relations
                                .get_mut(&relation_id)
                                .expect("relation key from the same map");
                            relation
                                .members
                                .retain(|member| !(member.kind == "node" && member.id == id));
                        }
                    }
                },
                Primitive::Way(id) => match resolved.way(id) {
                    Some(way) => {
                        for node in &way.nodes {
                            if data.node(*node).is_none()
                                && let Some(node) = resolved.node(*node)
                            {
                                data.insert_node(node.clone());
                            }
                        }
                        data.insert_way(way.clone());
                    }
                    None => {
                        data.ways.remove(&id);
                        for relation_id in data.relations.keys().copied().collect::<Vec<_>>() {
                            let relation = data
                                .relations
                                .get_mut(&relation_id)
                                .expect("relation key from the same map");
                            relation
                                .members
                                .retain(|member| !(member.kind == "way" && member.id == id));
                        }
                    }
                },
                Primitive::Relation(id) => match resolved.relation(id) {
                    Some(relation) => {
                        for member in &relation.members {
                            match member.kind.as_str() {
                                "node" => {
                                    if data.node(member.id).is_none()
                                        && let Some(node) = resolved.node(member.id)
                                    {
                                        data.insert_node(node.clone());
                                    }
                                }
                                "way" => {
                                    if data.way(member.id).is_none()
                                        && let Some(way) = resolved.way(member.id)
                                    {
                                        data.insert_way(way.clone());
                                    }
                                }
                                _ => {
                                    if data.relation(member.id).is_none()
                                        && let Some(member) = resolved.relation(member.id)
                                    {
                                        data.insert_relation(member.clone());
                                    }
                                }
                            }
                        }
                        data.insert_relation(relation.clone());
                    }
                    None => {
                        data.relations.remove(&id);
                        for relation_id in data.relations.keys().copied().collect::<Vec<_>>() {
                            let relation = data
                                .relations
                                .get_mut(&relation_id)
                                .expect("relation key from the same map");
                            relation
                                .members
                                .retain(|member| !(member.kind == "relation" && member.id == id));
                        }
                    }
                },
            }
            Ok(())
        })
    }

    /// Applies one validator fix as a single undoable command. The fixes come
    /// from [`crate::validation::validate`], so the validator and the editor
    /// share the same description of what can be repaired automatically.
    pub fn apply_validation_fix(&mut self, fix: &crate::validation::Fix) -> Result<(), EditError> {
        use crate::validation::Fix;
        match fix {
            Fix::Delete(primitive) => {
                // A way fix also removes its now-orphaned untagged nodes,
                // like JOSM's DeleteCommand default.
                self.delete_detaching(&[to_editor_primitive(*primitive)], true)?;
                Ok(())
            }
            Fix::DeleteAll(primitives) => {
                let primitives: Vec<Primitive> = primitives
                    .iter()
                    .map(|primitive| to_editor_primitive(*primitive))
                    .collect();
                self.delete_detaching(&primitives, true)?;
                Ok(())
            }
            Fix::CloseWay(way) => self.close_way(*way),
            Fix::MergeNodes(nodes) => match nodes.split_first() {
                Some((target, sources)) if !sources.is_empty() => {
                    self.merge_nodes_checked(*target, sources)
                }
                _ => Ok(()),
            },
            Fix::ReverseWay(way) => self.reverse_way(*way),
            Fix::RemoveRelationMembers { relation, members } => {
                self.apply("Remove relation members", |data, _| {
                    let Some(target) = data.relation_mut(*relation) else {
                        return err(format!("relation {relation} does not exist"));
                    };
                    if target.deleted {
                        return err(format!("relation {relation} is deleted"));
                    }
                    let before = target.members.len();
                    target.members.retain(|member| {
                        !members.iter().any(|primitive| {
                            let (kind, id) = validation_ref(primitive);
                            member.kind == kind && member.id == id
                        })
                    });
                    if target.members.len() == before {
                        return err(format!("relation {relation} has no such member"));
                    }
                    target.modified = true;
                    Ok(())
                })
            }
            Fix::RemoveWayNode { way, node } => self.apply("Remove duplicated node", |data, _| {
                let Some(target) = data.way_mut(*way) else {
                    return err(format!("way {way} does not exist"));
                };
                if target.deleted {
                    return err(format!("way {way} is deleted"));
                }
                // Drop the second node of the first repeated pair.
                if let Some(index) = target
                    .nodes
                    .windows(2)
                    .position(|pair| pair[0] == *node && pair[1] == *node)
                {
                    target.nodes.remove(index + 1);
                    target.modified = true;
                    Ok(())
                } else {
                    err(format!("way {way} has no duplicated node {node}"))
                }
            }),
            Fix::RemoveRepeatedRelationMembers { relation, members } => {
                self.apply("Remove repeated relation members", |data, _| {
                    let Some(target) = data.relation_mut(*relation) else {
                        return err(format!("relation {relation} does not exist"));
                    };
                    if target.deleted {
                        return err(format!("relation {relation} is deleted"));
                    }
                    let repeated: BTreeSet<(String, i64)> = members
                        .iter()
                        .map(|primitive| (primitive.kind().to_string(), primitive.id()))
                        .collect();
                    let mut kept = BTreeSet::new();
                    let before = target.members.len();
                    target.members.retain(|member| {
                        let key = (member.kind.clone(), member.id);
                        if repeated.contains(&key) {
                            kept.insert(key)
                        } else {
                            true
                        }
                    });
                    if target.members.len() == before {
                        return err(format!("relation {relation} has no repeated members"));
                    }
                    target.modified = true;
                    Ok(())
                })
            }
            Fix::SetTag {
                primitive,
                key,
                value,
            } => self.set_tag(to_editor_primitive(*primitive), key, Some(value)),
            Fix::AddTag {
                primitive,
                key,
                value,
            } => self.set_tag(to_editor_primitive(*primitive), key, Some(value)),
            Fix::RemoveTag { primitive, key } => {
                self.set_tag(to_editor_primitive(*primitive), key, None)
            }
            Fix::ChangeKey {
                primitive,
                old_key,
                new_key,
            } => {
                let target = to_editor_primitive(*primitive);
                self.apply("Change key", |data, _| {
                    let tags = match target {
                        Primitive::Node(id) => data
                            .node_mut(id)
                            .filter(|node| !node.deleted)
                            .map(|node| (&mut node.tags, &mut node.modified)),
                        Primitive::Way(id) => data
                            .way_mut(id)
                            .filter(|way| !way.deleted)
                            .map(|way| (&mut way.tags, &mut way.modified)),
                        Primitive::Relation(id) => data
                            .relation_mut(id)
                            .filter(|relation| !relation.deleted)
                            .map(|relation| (&mut relation.tags, &mut relation.modified)),
                    };
                    let Some((tags, modified)) = tags else {
                        return err(format!(
                            "primitive {} does not exist or is deleted",
                            target.id()
                        ));
                    };
                    let Some(value) = tags.get(old_key).map(str::to_owned) else {
                        return err(format!("primitive {} has no tag {old_key}", target.id()));
                    };
                    tags.put(new_key.clone(), value);
                    tags.remove(old_key);
                    *modified = true;
                    Ok(())
                })
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Layer merging (JOSM DataSetMerger)
// ---------------------------------------------------------------------------

/// The outcome of JOSM's `DataSetMerger.mergeById` for one shared primitive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MergeDecision {
    /// Keep the target as it is.
    Keep,
    /// Keep the target but clear its modified flag (same version, equal data).
    KeepUnmodified,
    /// Replace the target with the source version.
    TakeSource,
    /// The source is deleted and the target is untouched: delete the target.
    DeleteTarget,
    /// The versions cannot be merged automatically: keep the target.
    Conflict,
}

/// The attributes `mergeById` looks at, for one target/source pair.
struct MergeInput {
    version: u32,
    source_version: u32,
    modified: bool,
    source_modified: bool,
    deleted: bool,
    source_deleted: bool,
    visible: bool,
    source_visible: bool,
    semantically_equal: bool,
}

/// JOSM's `DataSetMerger.mergeById` decision chain.
fn merge_decision(input: MergeInput) -> Result<MergeDecision, EditError> {
    let MergeInput {
        version,
        source_version,
        modified,
        source_modified,
        deleted,
        source_deleted,
        visible,
        source_visible,
        semantically_equal,
    } = input;
    if version > source_version {
        // The target is newer: keep it.
        return Ok(MergeDecision::Keep);
    }
    let same_version = version == source_version;
    if same_version && !modified && !source_modified && visible != source_visible {
        return err(format!(
            "conflict in the visible attribute for version {version}"
        ));
    }
    let decision = if !modified && source_deleted {
        MergeDecision::DeleteTarget
    } else if deleted && source_deleted && !same_version {
        MergeDecision::TakeSource
    } else if deleted && !source_deleted && same_version {
        // Same version but the target is deleted: the target wins, unless the
        // source has unsaved changes.
        if source_modified {
            MergeDecision::Conflict
        } else {
            MergeDecision::Keep
        }
    } else if !modified {
        MergeDecision::TakeSource
    } else if modified && !source_modified && same_version {
        if semantically_equal {
            MergeDecision::KeepUnmodified
        } else {
            MergeDecision::Keep
        }
    } else if source_deleted != deleted || !semantically_equal {
        MergeDecision::Conflict
    } else {
        MergeDecision::TakeSource
    };
    Ok(decision)
}

fn same_node(a: &Node, b: &Node) -> bool {
    a.deleted == b.deleted && a.lat == b.lat && a.lon == b.lon && a.tags == b.tags
}

/// Every way and relation of `data` that references `primitive`.
fn referrers(data: &DataSet, primitive: Primitive) -> Vec<Primitive> {
    let (kind, id) = match primitive {
        Primitive::Node(id) => ("node", id),
        Primitive::Way(id) => ("way", id),
        Primitive::Relation(id) => ("relation", id),
    };
    let mut out = Vec::new();
    for way in data.ways.values() {
        if kind == "node" && way.nodes.contains(&id) {
            out.push(Primitive::Way(way.id));
        }
    }
    for relation in data.relations.values() {
        if relation
            .members
            .iter()
            .any(|member| member.kind == kind && member.id == id)
        {
            out.push(Primitive::Relation(relation.id));
        }
    }
    out
}

fn push_conflict(conflicts: &mut Vec<Primitive>, primitive: Primitive) {
    if !conflicts.contains(&primitive) {
        conflicts.push(primitive);
    }
}

/// The merge itself: JOSM's `DataSetMerger.merge` in one pass over nodes, ways
/// and relations, then `fixReferences` and `deleteMarkedObjects`.
fn merge_data(
    data: &mut DataSet,
    ids: &mut IdGenerator,
    source: &DataSet,
) -> Result<MergeLayerReport, EditError> {
    let mut report = MergeLayerReport::default();
    let mut node_map: BTreeMap<i64, i64> = BTreeMap::new();
    let mut way_map: BTreeMap<i64, i64> = BTreeMap::new();
    let mut relation_map: BTreeMap<i64, i64> = BTreeMap::new();
    // Source primitives whose children (way nodes, relation members) must be
    // rewritten to the merged target primitives.
    let mut merged_children: Vec<Primitive> = Vec::new();
    let mut to_delete: Vec<Primitive> = Vec::new();
    let mut conflicts: Vec<Primitive> = Vec::new();

    for source_node in source.nodes.values() {
        if source_node.id < 0 {
            if source_node.deleted {
                continue;
            }
            let candidate = data
                .nodes
                .values()
                .find(|target| target.id < 0 && !target.deleted && same_node(target, source_node))
                .map(|target| target.id);
            let target_id = match candidate {
                Some(id) => {
                    let target = data.node_mut(id).expect("candidate read above");
                    target.meta = source_node.meta.clone();
                    target.modified = source_node.modified;
                    id
                }
                None => {
                    let id = ids.new_node();
                    let mut clone = source_node.clone();
                    clone.id = id;
                    data.insert_node(clone);
                    report.added += 1;
                    id
                }
            };
            node_map.insert(source_node.id, target_id);
            merged_children.push(Primitive::Node(source_node.id));
            continue;
        }
        let Some(target) = data.node(source_node.id).cloned() else {
            data.insert_node(source_node.clone());
            node_map.insert(source_node.id, source_node.id);
            merged_children.push(Primitive::Node(source_node.id));
            report.added += 1;
            continue;
        };
        node_map.insert(source_node.id, target.id);
        let decision = merge_decision(MergeInput {
            version: target.meta.version,
            source_version: source_node.meta.version,
            modified: target.modified,
            source_modified: source_node.modified,
            deleted: target.deleted,
            source_deleted: source_node.deleted,
            visible: target.meta.visible,
            source_visible: source_node.meta.visible,
            semantically_equal: same_node(&target, source_node),
        })?;
        match decision {
            MergeDecision::Keep => {}
            MergeDecision::KeepUnmodified => {
                if let Some(target) = data.node_mut(target.id) {
                    target.modified = false;
                }
            }
            MergeDecision::TakeSource => {
                data.insert_node(source_node.clone());
                merged_children.push(Primitive::Node(source_node.id));
                report.updated += 1;
            }
            MergeDecision::DeleteTarget => to_delete.push(Primitive::Node(target.id)),
            MergeDecision::Conflict => push_conflict(&mut conflicts, Primitive::Node(target.id)),
        }
    }

    for source_way in source.ways.values() {
        if source_way.id < 0 {
            if source_way.deleted {
                continue;
            }
            let candidate = data
                .ways
                .values()
                .find(|target| {
                    if target.id >= 0 || target.deleted {
                        return false;
                    }
                    let nodes: Vec<i64> = source_way
                        .nodes
                        .iter()
                        .map(|node| node_map.get(node).copied().unwrap_or(*node))
                        .collect();
                    target.nodes == nodes && target.tags == source_way.tags
                })
                .map(|target| target.id);
            let target_id = match candidate {
                Some(id) => {
                    let target = data.way_mut(id).expect("candidate read above");
                    target.meta = source_way.meta.clone();
                    target.modified = source_way.modified;
                    id
                }
                None => {
                    let id = ids.new_way();
                    let mut clone = source_way.clone();
                    clone.id = id;
                    data.insert_way(clone);
                    report.added += 1;
                    id
                }
            };
            way_map.insert(source_way.id, target_id);
            merged_children.push(Primitive::Way(source_way.id));
            continue;
        }
        let Some(target) = data.way(source_way.id).cloned() else {
            data.insert_way(source_way.clone());
            way_map.insert(source_way.id, source_way.id);
            merged_children.push(Primitive::Way(source_way.id));
            report.added += 1;
            continue;
        };
        way_map.insert(source_way.id, target.id);
        let nodes: Vec<i64> = source_way
            .nodes
            .iter()
            .map(|node| node_map.get(node).copied().unwrap_or(*node))
            .collect();
        let equal = target.deleted == source_way.deleted
            && target.nodes == nodes
            && target.tags == source_way.tags;
        let decision = merge_decision(MergeInput {
            version: target.meta.version,
            source_version: source_way.meta.version,
            modified: target.modified,
            source_modified: source_way.modified,
            deleted: target.deleted,
            source_deleted: source_way.deleted,
            visible: target.meta.visible,
            source_visible: source_way.meta.visible,
            semantically_equal: equal,
        })?;
        match decision {
            MergeDecision::Keep => {}
            MergeDecision::KeepUnmodified => {
                if let Some(target) = data.way_mut(target.id) {
                    target.modified = false;
                }
            }
            MergeDecision::TakeSource => {
                data.insert_way(source_way.clone());
                merged_children.push(Primitive::Way(source_way.id));
                report.updated += 1;
            }
            MergeDecision::DeleteTarget => to_delete.push(Primitive::Way(target.id)),
            MergeDecision::Conflict => push_conflict(&mut conflicts, Primitive::Way(target.id)),
        }
    }

    for source_relation in source.relations.values() {
        if source_relation.id < 0 {
            if source_relation.deleted {
                continue;
            }
            let candidate = data
                .relations
                .values()
                .find(|target| {
                    if target.id >= 0 || target.deleted {
                        return false;
                    }
                    let members: Vec<Member> = source_relation
                        .members
                        .iter()
                        .map(|member| Member {
                            kind: member.kind.clone(),
                            id: match member.kind.as_str() {
                                "way" => way_map.get(&member.id).copied().unwrap_or(member.id),
                                "relation" => {
                                    relation_map.get(&member.id).copied().unwrap_or(member.id)
                                }
                                _ => node_map.get(&member.id).copied().unwrap_or(member.id),
                            },
                            role: member.role.clone(),
                        })
                        .collect();
                    target.members == members && target.tags == source_relation.tags
                })
                .map(|target| target.id);
            let target_id = match candidate {
                Some(id) => {
                    let target = data.relation_mut(id).expect("candidate read above");
                    target.meta = source_relation.meta.clone();
                    target.modified = source_relation.modified;
                    id
                }
                None => {
                    let id = ids.new_relation();
                    let mut clone = source_relation.clone();
                    clone.id = id;
                    data.insert_relation(clone);
                    report.added += 1;
                    id
                }
            };
            relation_map.insert(source_relation.id, target_id);
            merged_children.push(Primitive::Relation(source_relation.id));
            continue;
        }
        let Some(target) = data.relation(source_relation.id).cloned() else {
            data.insert_relation(source_relation.clone());
            relation_map.insert(source_relation.id, source_relation.id);
            merged_children.push(Primitive::Relation(source_relation.id));
            report.added += 1;
            continue;
        };
        relation_map.insert(source_relation.id, target.id);
        let members: Vec<Member> = source_relation
            .members
            .iter()
            .map(|member| Member {
                kind: member.kind.clone(),
                id: match member.kind.as_str() {
                    "way" => way_map.get(&member.id).copied().unwrap_or(member.id),
                    "relation" => relation_map.get(&member.id).copied().unwrap_or(member.id),
                    _ => node_map.get(&member.id).copied().unwrap_or(member.id),
                },
                role: member.role.clone(),
            })
            .collect();
        let equal = target.deleted == source_relation.deleted
            && target.members == members
            && target.tags == source_relation.tags;
        let decision = merge_decision(MergeInput {
            version: target.meta.version,
            source_version: source_relation.meta.version,
            modified: target.modified,
            source_modified: source_relation.modified,
            deleted: target.deleted,
            source_deleted: source_relation.deleted,
            visible: target.meta.visible,
            source_visible: source_relation.meta.visible,
            semantically_equal: equal,
        })?;
        match decision {
            MergeDecision::Keep => {}
            MergeDecision::KeepUnmodified => {
                if let Some(target) = data.relation_mut(target.id) {
                    target.modified = false;
                }
            }
            MergeDecision::TakeSource => {
                data.insert_relation(source_relation.clone());
                merged_children.push(Primitive::Relation(source_relation.id));
                report.updated += 1;
            }
            MergeDecision::DeleteTarget => to_delete.push(Primitive::Relation(target.id)),
            MergeDecision::Conflict => {
                push_conflict(&mut conflicts, Primitive::Relation(target.id))
            }
        }
    }

    // fixReferences: rewrite the children of every merged way/relation to the
    // target primitives and revive deleted children with a conflict.
    for source_way in source.ways.values() {
        let Some(target_id) = way_map.get(&source_way.id).copied() else {
            continue;
        };
        if !merged_children.contains(&Primitive::Way(source_way.id))
            || conflicts.contains(&Primitive::Way(target_id))
        {
            continue;
        }
        let mut nodes = Vec::with_capacity(source_way.nodes.len());
        for node in &source_way.nodes {
            let target_node = node_map.get(node).copied().unwrap_or(*node);
            if data.node(target_node).is_some_and(|node| node.deleted)
                && !conflicts.contains(&Primitive::Node(target_node))
            {
                push_conflict(&mut conflicts, Primitive::Node(target_node));
                if let Some(node) = data.node_mut(target_node) {
                    node.deleted = false;
                }
            }
            nodes.push(target_node);
        }
        if let Some(target) = data.way_mut(target_id) {
            target.nodes = nodes;
        }
    }
    for source_relation in source.relations.values() {
        let Some(target_id) = relation_map.get(&source_relation.id).copied() else {
            continue;
        };
        if !merged_children.contains(&Primitive::Relation(source_relation.id))
            || conflicts.contains(&Primitive::Relation(target_id))
        {
            continue;
        }
        let mut members = Vec::with_capacity(source_relation.members.len());
        for member in &source_relation.members {
            let target_member = match member.kind.as_str() {
                "way" => way_map.get(&member.id).copied().unwrap_or(member.id),
                "relation" => relation_map.get(&member.id).copied().unwrap_or(member.id),
                _ => node_map.get(&member.id).copied().unwrap_or(member.id),
            };
            let primitive = match member.kind.as_str() {
                "way" => Primitive::Way(target_member),
                "relation" => Primitive::Relation(target_member),
                _ => Primitive::Node(target_member),
            };
            let deleted = match primitive {
                Primitive::Node(id) => data.node(id).is_some_and(|node| node.deleted),
                Primitive::Way(id) => data.way(id).is_some_and(|way| way.deleted),
                Primitive::Relation(id) => {
                    data.relation(id).is_some_and(|relation| relation.deleted)
                }
            };
            if deleted && !conflicts.contains(&primitive) {
                push_conflict(&mut conflicts, primitive);
                match primitive {
                    Primitive::Node(id) => {
                        if let Some(node) = data.node_mut(id) {
                            node.deleted = false;
                        }
                    }
                    Primitive::Way(id) => {
                        if let Some(way) = data.way_mut(id) {
                            way.deleted = false;
                        }
                    }
                    Primitive::Relation(id) => {
                        if let Some(relation) = data.relation_mut(id) {
                            relation.deleted = false;
                        }
                    }
                }
            }
            members.push(Member {
                kind: member.kind.clone(),
                id: target_member,
                role: member.role.clone(),
            });
        }
        if let Some(target) = data.relation_mut(target_id) {
            target.members = members;
        }
    }

    // deleteMarkedObjects: delete a marked target when none of its referrers
    // survives; otherwise keep it and report the conflict.
    let marked = to_delete.clone();
    for primitive in to_delete {
        let refs = referrers(data, primitive);
        if refs.iter().any(|referrer| !marked.contains(referrer)) {
            push_conflict(&mut conflicts, primitive);
            continue;
        }
        match primitive {
            Primitive::Node(id) => {
                if let Some(source) = source.node(id) {
                    let mut node = source.clone();
                    node.deleted = true;
                    node.modified = true;
                    data.insert_node(node);
                }
            }
            Primitive::Way(id) => {
                if let Some(source) = source.way(id) {
                    let mut way = source.clone();
                    way.deleted = true;
                    way.modified = true;
                    data.insert_way(way);
                }
            }
            Primitive::Relation(id) => {
                if let Some(source) = source.relation(id) {
                    let mut relation = source.clone();
                    relation.deleted = true;
                    relation.modified = true;
                    data.insert_relation(relation);
                }
            }
        }
    }

    if data.bounds.is_none() {
        data.bounds = source.bounds;
    }
    report.conflicts = conflicts;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugin::MapModeWayNode;

    fn three_node_way() -> Editor {
        let mut editor = Editor::from_data(DataSet::default());
        let a = editor.add_node(0.0, 0.0).unwrap();
        let b = editor.add_node(0.0, 1.0).unwrap();
        let c = editor.add_node(0.0, 2.0).unwrap();
        editor.add_way(&[a, b, c]).unwrap();
        editor
    }

    #[test]
    fn undo_and_redo_restore_whole_data_sets() {
        let mut editor = three_node_way();
        let way = editor.data.way_ids().next().unwrap();
        editor.reverse_way(way).unwrap();
        assert_eq!(editor.data.way(way).unwrap().nodes.len(), 3);
        let original = editor.data.way(way).unwrap().nodes.clone();
        assert!(editor.undo());
        assert!(editor.can_redo());
        assert!(editor.redo());
        assert_eq!(editor.data.way(way).unwrap().nodes, original);
    }

    #[test]
    fn close_way_appends_the_first_node() {
        let mut editor = three_node_way();
        let way = editor.data.way_ids().next().unwrap();
        editor.close_way(way).unwrap();
        let closed = editor.data.way(way).unwrap();
        assert!(closed.is_closed());
        assert_eq!(closed.nodes.len(), 4);
        assert!(editor.close_way(way).is_err(), "already closed");
        assert!(editor.undo());
        assert_eq!(editor.data.way(way).unwrap().nodes.len(), 3);

        let a = editor.add_node(1.0, 1.0).unwrap();
        let b = editor.add_node(2.0, 2.0).unwrap();
        let short = editor.add_way(&[a, b]).unwrap();
        assert!(editor.close_way(short).is_err(), "two nodes cannot close");
    }

    #[test]
    fn history_lists_labels_and_can_jump() {
        let mut editor = three_node_way();
        let way = editor.data.way_ids().next().unwrap();
        let node = editor.data.way(way).unwrap().nodes[0];
        let start = editor.history_position();
        editor.reverse_way(way).unwrap();
        editor.move_node(node, 1.0, 2.0).unwrap();
        let history = editor.history();
        assert_eq!(history.len(), start + 2);
        assert!(
            history[start].label.contains("Reverse"),
            "{:?}",
            history[start]
        );
        assert!(
            history[start + 1].label.contains("Move"),
            "{:?}",
            history[start + 1]
        );
        assert!(history.iter().all(|entry| !entry.undone));

        assert_eq!(editor.go_to_history(start), start);
        assert_eq!(editor.history_position(), start);
        assert!(editor.can_redo());
        assert!(editor.history()[start].undone);
        assert_eq!(editor.go_to_history(start + 2), start + 2);
        assert!(editor.can_undo());
        assert_eq!(editor.history_position(), start + 2);
    }

    #[test]
    fn split_keeps_first_longest_chunk_on_ties() {
        let mut editor = three_node_way();
        let way = editor.data.way_ids().next().unwrap();
        let middle = editor.data.way(way).unwrap().nodes[1];
        let new_ways = editor.split_way(way, &[middle]).unwrap();
        assert_eq!(new_ways.len(), 1);
        assert_eq!(editor.data.way(way).unwrap().nodes.len(), 2);
        assert_eq!(editor.data.way(new_ways[0]).unwrap().nodes.len(), 2);
    }

    #[test]
    fn mirror_rotate_and_scale_are_one_command_each() {
        let mut editor = Editor::default();
        let a = editor.add_node(0.0, 0.0).unwrap();
        let b = editor.add_node(0.0, 0.002).unwrap();
        let c = editor.add_node(0.002, 0.002).unwrap();
        let d = editor.add_node(0.002, 0.0).unwrap();
        let nodes = [a, b, c, d];
        let undo_before = editor.undo_len();

        assert_eq!(editor.mirror_nodes(&nodes).unwrap(), 4);
        assert_eq!(editor.undo_len(), undo_before + 1);
        assert!((editor.data.node(a).unwrap().lon - 0.002).abs() < 1e-12);
        assert!((editor.data.node(b).unwrap().lon).abs() < 1e-12);
        assert!(editor.undo());

        assert_eq!(editor.rotate_nodes(&nodes, 90.0).unwrap(), 4);
        // Clockwise: (0,0) around (0.001,0.001) lands at lat 0.002, lon 0.
        assert!((editor.data.node(a).unwrap().lat - 0.002).abs() < 1e-6);
        assert!((editor.data.node(a).unwrap().lon).abs() < 1e-6);
        assert!(editor.undo());

        assert_eq!(editor.scale_nodes(&nodes, 2.0).unwrap(), 4);
        assert!((editor.data.node(a).unwrap().lat + 0.001).abs() < 1e-6);
        assert!((editor.data.node(a).unwrap().lon + 0.001).abs() < 1e-6);
        assert!(editor.scale_nodes(&nodes, 0.0).is_err());
    }

    #[test]
    fn distribute_nodes_spaces_them_between_the_furthest_pair() {
        let mut editor = Editor::default();
        let a = editor.add_node(0.0, 0.0).unwrap();
        let b = editor.add_node(0.004, 0.001).unwrap();
        let c = editor.add_node(0.01, 0.01).unwrap();
        let undo_before = editor.undo_len();
        assert_eq!(editor.distribute_nodes(&[b, a, c]).unwrap(), 1);
        assert_eq!(editor.undo_len(), undo_before + 1);
        let node = editor.data.node(b).unwrap();
        assert!((node.lat - 0.005).abs() < 1e-6, "{}", node.lat);
        assert!((node.lon - 0.005).abs() < 1e-6, "{}", node.lon);
        assert!(editor.undo());
        assert_eq!(editor.data.node(b).unwrap().lat, 0.004);
        assert!(editor.distribute_nodes(&[a, b]).is_err());
    }

    #[test]
    fn distribute_along_a_way_spaces_its_nodes_evenly() {
        let mut editor = Editor::default();
        let a = editor.add_node(0.0, 0.0).unwrap();
        let b = editor.add_node(0.001, 0.002).unwrap();
        let c = editor.add_node(0.0, 0.004).unwrap();
        let d = editor.add_node(0.0, 0.01).unwrap();
        let way = editor.add_way(&[a, b, c, d]).unwrap();
        assert_eq!(editor.distribute_along_way(way, &[]).unwrap(), 2);
        assert!((editor.data.node(b).unwrap().lon - 0.01 / 3.0).abs() < 1e-9);
        assert!((editor.data.node(c).unwrap().lon - 0.02 / 3.0).abs() < 1e-9);

        // One kept node stays exactly where it is.
        let before = (
            editor.data.node(b).unwrap().lat,
            editor.data.node(b).unwrap().lon,
        );
        editor.distribute_along_way(way, &[b]).unwrap();
        assert_eq!(
            (
                editor.data.node(b).unwrap().lat,
                editor.data.node(b).unwrap().lon
            ),
            before
        );
        assert!(editor.distribute_along_way(way, &[a, b, c]).is_err());
    }

    #[test]
    fn simplify_removes_flat_nodes_and_keeps_required_ones() {
        let mut editor = Editor::default();
        let a = editor.add_node(0.0, 0.0).unwrap();
        let flat = editor.add_node(0.00001, 0.001).unwrap();
        let c = editor.add_node(0.0, 0.002).unwrap();
        let way = editor.add_way(&[a, flat, c]).unwrap();
        let undo_before = editor.undo_len();
        assert_eq!(editor.simplify_way(way, 5.0).unwrap(), 1);
        assert_eq!(editor.data.way(way).unwrap().nodes, vec![a, c]);
        assert!(editor.data.node(flat).unwrap().deleted);
        assert_eq!(editor.undo_len(), undo_before + 1);
        assert!(editor.undo());
        assert!(!editor.data.node(flat).unwrap().deleted);
        assert_eq!(editor.data.way(way).unwrap().nodes, vec![a, flat, c]);

        // A small threshold keeps the node.
        assert_eq!(editor.simplify_way(way, 0.5).unwrap(), 0);

        // A tagged node and a node shared with another way are required.
        editor
            .set_tag(Primitive::Node(flat), "name", Some("corner"))
            .unwrap();
        assert_eq!(editor.simplify_way(way, 100.0).unwrap(), 0);
        editor.set_tag(Primitive::Node(flat), "name", None).unwrap();
        let d = editor.add_node(0.001, 0.001).unwrap();
        editor.add_way(&[flat, d]).unwrap();
        assert_eq!(editor.simplify_way(way, 100.0).unwrap(), 0);
        assert!(editor.simplify_way(way, 0.0).is_err());
    }

    #[test]
    fn simplify_keeps_a_closed_way_closed() {
        let mut editor = Editor::default();
        let a = editor.add_node(0.0, 0.0).unwrap();
        let mid = editor.add_node(0.0, 0.001).unwrap();
        let b = editor.add_node(0.0, 0.002).unwrap();
        let c = editor.add_node(0.002, 0.002).unwrap();
        let d = editor.add_node(0.002, 0.0).unwrap();
        let way = editor.add_way(&[a, mid, b, c, d, a]).unwrap();
        assert_eq!(editor.simplify_way(way, 5.0).unwrap(), 1);
        let nodes = editor.data.way(way).unwrap().nodes.clone();
        assert!(editor.data.way(way).unwrap().is_closed());
        assert_eq!(nodes.first(), nodes.last());
        assert!(!nodes.contains(&mid));
    }

    #[test]
    fn splitting_at_a_clicked_segment_is_one_command() {
        let mut editor = three_node_way();
        let way = editor.data.way_ids().next().unwrap();
        let before = editor.data.way(way).unwrap().nodes.clone();
        let undo_before = editor.undo_len();
        let new_ways = editor.split_way_at_segment(way, 1, 0.0, 1.5).unwrap();
        assert_eq!(editor.undo_len(), undo_before + 1);
        assert_eq!(new_ways.len(), 1);
        let inserted = editor.data.way(new_ways[0]).unwrap().nodes[0];
        assert_eq!(editor.data.node(inserted).unwrap().lon, 1.5);
        assert!(editor.data.way(way).unwrap().nodes.contains(&inserted));
        assert!(editor.undo());
        assert_eq!(editor.data.way(way).unwrap().nodes, before);
    }

    #[test]
    fn merge_nodes_replaces_references_in_ways() {
        let mut editor = three_node_way();
        let way = editor.data.way_ids().next().unwrap();
        let nodes = editor.data.way(way).unwrap().nodes.clone();
        editor.merge_nodes(nodes[0], &[nodes[1]]).unwrap();
        assert_eq!(
            editor.data.way(way).unwrap().nodes,
            vec![nodes[0], nodes[2]]
        );
        assert!(editor.data.node(nodes[1]).unwrap().deleted);
    }

    #[test]
    fn merge_nodes_unions_tags_and_keeps_relation_member_order() {
        let mut editor = Editor::default();
        let mut tags = Tags::new();
        tags.put("name", "A");
        let a = editor.add_node_with_tags(0.0, 0.0, &tags).unwrap();
        let mut tags = Tags::new();
        tags.put("amenity", "bench");
        let b = editor.add_node_with_tags(0.0, 0.0, &tags).unwrap();
        let c = editor.add_node(0.0, 1.0).unwrap();
        let way = editor.add_way(&[a, b, c]).unwrap();
        let relation = editor
            .add_relation(
                &[
                    Member {
                        kind: "node".to_string(),
                        id: a,
                        role: "outer".to_string(),
                    },
                    Member {
                        kind: "node".to_string(),
                        id: b,
                        role: "outer".to_string(),
                    },
                    Member {
                        kind: "way".to_string(),
                        id: way,
                        role: "outer".to_string(),
                    },
                ],
                &Tags::new(),
            )
            .unwrap();
        editor.merge_nodes(a, &[b]).unwrap();
        let node = editor.data.node(a).unwrap();
        assert_eq!(node.tags.get("name"), Some("A"));
        assert_eq!(node.tags.get("amenity"), Some("bench"));
        assert!(editor.data.node(b).unwrap().deleted);
        let members: Vec<(String, i64)> = editor
            .data
            .relation(relation)
            .unwrap()
            .members
            .iter()
            .map(|member| (member.kind.clone(), member.id))
            .collect();
        assert_eq!(
            members,
            vec![("node".to_string(), a), ("way".to_string(), way)]
        );
    }

    #[test]
    fn merge_nodes_with_conflicting_tags_changes_nothing() {
        let mut editor = Editor::default();
        let mut tags = Tags::new();
        tags.put("name", "A");
        let a = editor.add_node_with_tags(0.0, 0.0, &tags).unwrap();
        let mut tags = Tags::new();
        tags.put("name", "B");
        let b = editor.add_node_with_tags(0.0, 0.0, &tags).unwrap();
        let undo = editor.undo_len();
        assert!(editor.merge_nodes_checked(a, &[b]).is_err());
        assert_eq!(editor.undo_len(), undo, "a failed merge adds no undo step");
        assert_eq!(editor.data.node(a).unwrap().tags.get("name"), Some("A"));
        assert!(!editor.data.node(b).unwrap().deleted);
        // The workflow command keeps JOSM's recorded permissive behavior.
        editor.merge_nodes(a, &[b]).unwrap();
        assert!(editor.data.node(b).unwrap().deleted);
    }

    #[test]
    fn merge_nodes_with_conflicting_relation_roles_changes_nothing() {
        let mut editor = Editor::default();
        let a = editor.add_node(0.0, 0.0).unwrap();
        let b = editor.add_node(0.0, 0.0).unwrap();
        let relation = editor
            .add_relation(
                &[
                    Member {
                        kind: "node".to_string(),
                        id: a,
                        role: "outer".to_string(),
                    },
                    Member {
                        kind: "node".to_string(),
                        id: b,
                        role: "inner".to_string(),
                    },
                ],
                &Tags::new(),
            )
            .unwrap();
        assert!(editor.merge_nodes_checked(a, &[b]).is_err());
        assert_eq!(editor.data.relation(relation).unwrap().members.len(), 2);
        assert!(!editor.data.node(b).unwrap().deleted);
    }

    #[test]
    fn a_failed_command_adds_no_undo_step() {
        let mut editor = three_node_way();
        let way = editor.data.way_ids().next().unwrap();
        editor.close_way(way).unwrap();
        let undo = editor.undo_len();
        assert!(editor.close_way(way).is_err(), "already closed");
        assert_eq!(editor.undo_len(), undo);
        assert!(editor.undo());
        assert_eq!(editor.data.way(way).unwrap().nodes.len(), 3);
    }

    #[test]
    fn inserts_a_node_into_a_segment() {
        let mut editor = three_node_way();
        let way = editor.data.way_ids().next().unwrap();
        let nodes = editor.data.way(way).unwrap().nodes.clone();
        let new = editor.add_node(1.0, 1.0).unwrap();

        editor.insert_node_into_way(way, 0, new).unwrap();
        assert_eq!(
            editor.data.way(way).unwrap().nodes,
            vec![nodes[0], new, nodes[1], nodes[2]]
        );
        assert!(editor.insert_node_into_way(way, 9, new).is_err());

        assert!(editor.undo());
        assert_eq!(editor.data.way(way).unwrap().nodes, nodes);
    }

    #[test]
    fn insert_into_a_closed_way_keeps_it_closed() {
        let mut editor = Editor::from_data(DataSet::default());
        let a = editor.add_node(0.0, 0.0).unwrap();
        let b = editor.add_node(1.0, 0.0).unwrap();
        let c = editor.add_node(1.0, 1.0).unwrap();
        let way = editor.add_way(&[a, b, c, a]).unwrap();
        let x = editor.add_node(0.5, 0.5).unwrap();

        // Segment c -> a is the wrap-around segment of the closed way.
        editor.insert_node_into_way(way, 2, x).unwrap();
        assert_eq!(editor.data.way(way).unwrap().nodes, vec![a, b, c, x, a]);
        assert!(editor.data.way(way).unwrap().is_closed());
    }

    #[test]
    fn add_node_into_way_is_one_command() {
        let mut editor = three_node_way();
        let way = editor.data.way_ids().next().unwrap();
        let nodes = editor.data.way(way).unwrap().nodes.clone();
        let undo_before = editor.undo_len();

        let id = editor.add_node_into_way(way, 1, 2.0, 2.0).unwrap();
        assert_eq!(editor.undo_len(), undo_before + 1);
        assert!(editor.data.node(id).is_some());
        assert_eq!(
            editor.data.way(way).unwrap().nodes,
            vec![nodes[0], nodes[1], id, nodes[2]]
        );
    }

    #[test]
    fn deleting_a_node_detaches_it_and_drops_short_ways() {
        let mut editor = three_node_way();
        let way = editor.data.way_ids().next().unwrap();
        let nodes = editor.data.way(way).unwrap().nodes.clone();

        let report = editor
            .delete_detaching(&[Primitive::Node(nodes[1])], false)
            .unwrap();
        assert_eq!(
            editor.data.way(way).unwrap().nodes,
            vec![nodes[0], nodes[2]]
        );
        assert_eq!(report.changed_ways, vec![way]);
        assert!(!editor.data.way(way).unwrap().deleted);

        // The way would keep a single node, so JOSM deletes the way as well.
        let report = editor
            .delete_detaching(&[Primitive::Node(nodes[0])], false)
            .unwrap();
        assert!(editor.data.way(way).unwrap().deleted);
        assert!(report.deleted.contains(&Primitive::Way(way)));
    }

    #[test]
    fn deleting_a_way_removes_only_unused_untagged_nodes() {
        let mut editor = Editor::from_data(DataSet::default());
        let a = editor.add_node(0.0, 0.0).unwrap();
        let b = editor.add_node(1.0, 0.0).unwrap();
        let c = editor.add_node(2.0, 0.0).unwrap();
        let d = editor.add_node(3.0, 0.0).unwrap();
        editor
            .set_tag(Primitive::Node(b), "name", Some("kept"))
            .unwrap();
        let way = editor.add_way(&[a, b, c]).unwrap();
        let other = editor.add_way(&[c, d]).unwrap();

        let report = editor
            .delete_detaching(&[Primitive::Way(way)], true)
            .unwrap();
        assert!(editor.data.node(a).unwrap().deleted);
        assert!(!editor.data.node(b).unwrap().deleted, "tagged node stays");
        assert!(
            !editor.data.node(c).unwrap().deleted,
            "node used by another way stays"
        );
        assert_eq!(report.deleted.len(), 2, "way and node a");
        assert!(!editor.data.way(other).unwrap().deleted);

        // Without the option the nodes are kept.
        editor.undo();
        let report = editor
            .delete_detaching(&[Primitive::Way(way)], false)
            .unwrap();
        assert_eq!(report.deleted, vec![Primitive::Way(way)]);
        assert!(!editor.data.node(a).unwrap().deleted);
    }

    #[test]
    fn deleting_from_a_relation_cleans_members_and_empty_relations() {
        let mut editor = Editor::from_data(DataSet::default());
        let a = editor.add_node(0.0, 0.0).unwrap();
        let b = editor.add_node(1.0, 0.0).unwrap();
        let c = editor.add_node(2.0, 0.0).unwrap();
        let way = editor.add_way(&[a, b, c]).unwrap();
        let member = |kind: &str, id: i64| Member {
            kind: kind.to_string(),
            id,
            role: String::new(),
        };
        let relation = editor
            .add_relation(&[member("way", way), member("node", a)], &Tags::new())
            .unwrap();

        let report = editor
            .delete_detaching(&[Primitive::Node(a)], false)
            .unwrap();
        assert_eq!(report.changed_relations, vec![relation]);
        assert_eq!(editor.data.relation(relation).unwrap().members.len(), 1);

        let report = editor
            .delete_detaching(&[Primitive::Way(way)], false)
            .unwrap();
        assert!(editor.data.relation(relation).unwrap().deleted);
        assert!(report.deleted.contains(&Primitive::Relation(relation)));
    }

    #[test]
    fn delete_with_references_deletes_direct_referrers_only() {
        let mut editor = Editor::from_data(DataSet::default());
        let a = editor.add_node(0.0, 0.0).unwrap();
        let b = editor.add_node(1.0, 0.0).unwrap();
        let way = editor.add_way(&[a, b]).unwrap();
        let member = |kind: &str, id: i64| Member {
            kind: kind.to_string(),
            id,
            role: String::new(),
        };
        let relation = editor
            .add_relation(&[member("way", way)], &Tags::new())
            .unwrap();
        let parent = editor
            .add_relation(&[member("relation", relation)], &Tags::new())
            .unwrap();
        let direct = editor
            .add_relation(&[member("node", a)], &Tags::new())
            .unwrap();

        let report = editor
            .delete_with_references(&[Primitive::Node(a)])
            .unwrap();
        for primitive in [
            Primitive::Node(a),
            Primitive::Way(way),
            Primitive::Relation(direct),
        ] {
            assert!(report.deleted.contains(&primitive), "{primitive:?}");
        }
        // JOSM adds only the direct referrers: the relation that refers to the deleted way
        // and the relation that refers to that relation stay untouched.
        assert!(!editor.data.relation(relation).unwrap().deleted);
        assert!(!editor.data.relation(parent).unwrap().deleted);
        assert!(editor.data.node(b).is_none_or(|node| !node.deleted));
    }

    #[test]
    fn join_node_to_way_inserts_and_moves_as_one_command() {
        let mut editor = three_node_way();
        let way = editor.data.way_ids().next().unwrap();
        let nodes = editor.data.way(way).unwrap().nodes.clone();
        let extra = editor.add_node(5.0, 5.0).unwrap();
        let undo_before = editor.undo_len();

        editor
            .join_node_to_way(extra, way, 0, Some((0.5, 0.5)))
            .unwrap();
        assert_eq!(editor.undo_len(), undo_before + 1);
        assert_eq!(
            editor.data.way(way).unwrap().nodes,
            vec![nodes[0], extra, nodes[1], nodes[2]]
        );
        let joined = editor.data.node(extra).unwrap();
        assert_eq!((joined.lat, joined.lon), (0.5, 0.5));

        // The node already sits on that segment now.
        assert!(editor.join_node_to_way(extra, way, 0, None).is_err());
        assert!(editor.join_node_to_way(999, way, 0, None).is_err());
        assert!(editor.join_node_to_way(extra, 999, 0, None).is_err());
        assert!(editor.join_node_to_way(extra, way, 9, None).is_err());

        assert!(editor.undo());
        assert_eq!(editor.data.way(way).unwrap().nodes, nodes);
        assert_eq!(editor.data.node(extra).unwrap().lat, 5.0);
    }

    #[test]
    fn unglue_duplicates_a_node_per_way_and_keeps_relations() {
        let mut editor = Editor::from_data(DataSet::default());
        let shared = editor.add_node(1.0, 2.0).unwrap();
        let a = editor.add_node(0.0, 0.0).unwrap();
        let b = editor.add_node(0.0, 3.0).unwrap();
        let way1 = editor.add_way(&[a, shared, b]).unwrap();
        let way2 = editor.add_way(&[shared, a]).unwrap();
        editor
            .set_tag(Primitive::Node(shared), "name", Some("crossing"))
            .unwrap();
        let relation = editor
            .add_relation(
                &[Member {
                    kind: "node".to_string(),
                    id: shared,
                    role: String::new(),
                }],
                &Tags::new(),
            )
            .unwrap();
        let undo_before = editor.undo_len();

        let clones = editor.unglue_node(shared, None).unwrap();
        assert_eq!(undo_before + 1, editor.undo_len());
        assert_eq!(clones.len(), 1);
        let clone = clones[0];
        assert_ne!(clone, shared);
        // The preferred way is the first by id; it keeps the original node.
        assert_eq!(editor.data.way(way1).unwrap().nodes, vec![a, shared, b]);
        assert_eq!(editor.data.way(way2).unwrap().nodes, vec![clone, a]);
        let copied = editor.data.node(clone).unwrap();
        assert_eq!((copied.lat, copied.lon), (1.0, 2.0));
        assert_eq!(copied.tags.get("name"), Some("crossing"));
        // Relation membership stays on the original node.
        assert_eq!(editor.data.relation(relation).unwrap().members.len(), 1);
        assert_eq!(
            editor.data.relation(relation).unwrap().members[0].id,
            shared
        );

        assert!(editor.undo());
        assert_eq!(editor.data.way(way2).unwrap().nodes, vec![shared, a]);
        assert!(editor.data.node(clone).is_none_or(|node| node.deleted));
    }

    #[test]
    fn unglue_opens_a_self_crossing_way_and_needs_a_real_glue() {
        let mut editor = Editor::from_data(DataSet::default());
        let a = editor.add_node(0.0, 0.0).unwrap();
        let b = editor.add_node(1.0, 0.0).unwrap();
        let c = editor.add_node(1.0, 1.0).unwrap();
        let way = editor.add_way(&[a, b, a, c]).unwrap();

        let clones = editor.unglue_node(a, Some(way)).unwrap();
        assert_eq!(clones.len(), 1);
        let nodes = editor.data.way(way).unwrap().nodes.clone();
        assert_eq!(nodes[0], a);
        assert_eq!(nodes[2], clones[0]);

        // A node used once by one way is not glued to anything.
        assert!(editor.unglue_node(b, None).is_err());
        assert!(editor.unglue_node(999, None).is_err());
        assert!(editor.unglue_node(c, Some(999)).is_err());
    }

    #[test]
    fn removing_nodes_from_a_way_reconnects_the_neighbours() {
        let mut editor = three_node_way();
        let way = editor.data.way_ids().next().unwrap();
        let nodes = editor.data.way(way).unwrap().nodes.clone();
        editor.remove_nodes_from_way(way, &[nodes[1]]).unwrap();
        assert_eq!(
            editor.data.way(way).unwrap().nodes,
            vec![nodes[0], nodes[2]]
        );
        assert!(!editor.data.node(nodes[1]).unwrap().deleted);
        assert!(editor.remove_nodes_from_way(way, &[nodes[1]]).is_err());
        assert!(editor.undo());
        assert_eq!(editor.data.way(way).unwrap().nodes, nodes);
    }

    #[test]
    fn copying_a_way_brings_its_nodes_and_paste_remaps_them() {
        let mut editor = three_node_way();
        let way = editor.data.way_ids().next().unwrap();
        let clipboard = Clipboard::copy(&editor.data, &[Primitive::Way(way)]).unwrap();
        assert_eq!(clipboard.nodes.len(), 3);
        assert_eq!(clipboard.ways.len(), 1);
        assert!(!clipboard.is_empty());
        assert_eq!(clipboard.len(), 4);

        let offset = (1.0, 2.0);
        let center = clipboard.center().unwrap();
        assert_eq!(center, (0.0, 1.0), "bbox centre of the three nodes");
        let undo_before = editor.undo_len();
        let pasted = editor.paste(&clipboard, offset).unwrap();
        assert_eq!(editor.undo_len(), undo_before + 1);
        assert_eq!(pasted.len(), 4);
        let Primitive::Way(new_way) = pasted[3] else {
            panic!("the way is pasted last");
        };
        assert_ne!(new_way, way);
        let copy = editor.data.way(new_way).unwrap();
        assert_eq!(copy.nodes.len(), 3);
        for node in &copy.nodes {
            let node = editor.data.node(*node).unwrap();
            assert!(node.id < 0);
        }
        let first = editor.data.node(copy.nodes[0]).unwrap();
        assert!((first.lat - offset.0).abs() < 1e-9);
        assert!((first.lon - offset.1).abs() < 1e-9);
        // The original way is untouched.
        assert_eq!(editor.data.way(way).unwrap().nodes.len(), 3);

        assert!(editor.undo());
        assert!(
            editor
                .data
                .way(new_way)
                .is_none_or(|way| way.deleted || way.nodes.is_empty())
        );
    }

    #[test]
    fn pasting_tags_applies_the_shared_clipboard_tags_once() {
        let mut editor = Editor::default();
        let a = editor.add_node(0.0, 0.0).unwrap();
        let b = editor.add_node(0.0, 1.0).unwrap();
        let c = editor.add_node(0.0, 2.0).unwrap();
        let mut tags = Tags::new();
        tags.put("amenity", "bench");
        tags.put("name", "A");
        editor.set_tags(Primitive::Node(a), &tags).unwrap();
        let mut other = Tags::new();
        other.put("amenity", "bench");
        other.put("name", "B");
        editor.set_tags(Primitive::Node(b), &other).unwrap();
        let clipboard =
            Clipboard::copy(&editor.data, &[Primitive::Node(a), Primitive::Node(b)]).unwrap();
        let common = clipboard.common_tags();
        assert_eq!(common.get("amenity"), Some("bench"));
        assert_eq!(common.get("name"), None, "conflicting values are dropped");

        let undo = editor.undo_len();
        editor.paste_tags(&[Primitive::Node(c)], &common).unwrap();
        assert_eq!(editor.undo_len(), undo + 1);
        assert_eq!(
            editor.data.node(c).unwrap().tags.get("amenity"),
            Some("bench")
        );
        assert!(editor.undo());
        assert_eq!(editor.data.node(c).unwrap().tags.get("amenity"), None);
    }

    #[test]
    fn copying_a_relation_brings_members_and_paste_remaps_them() {
        let mut editor = three_node_way();
        let way = editor.data.way_ids().next().unwrap();
        let relation = editor
            .add_relation(
                &[Member {
                    kind: "way".to_string(),
                    id: way,
                    role: "outer".to_string(),
                }],
                &Tags::new(),
            )
            .unwrap();
        let clipboard = Clipboard::copy(&editor.data, &[Primitive::Relation(relation)]).unwrap();
        assert_eq!(clipboard.ways.len(), 1);
        assert_eq!(clipboard.nodes.len(), 3);

        let pasted = editor.paste(&clipboard, (0.0, 0.0)).unwrap();
        let Primitive::Relation(new_relation) = pasted[4] else {
            panic!("the relation is pasted last: {pasted:?}");
        };
        let pasted_relation = editor.data.relation(new_relation).unwrap();
        assert_eq!(pasted_relation.members.len(), 1);
        assert_ne!(pasted_relation.members[0].id, way, "the member is remapped");
        assert!(editor.data.way(pasted_relation.members[0].id).is_some());
        assert_eq!(pasted_relation.tags.get("type"), None);
    }

    #[test]
    fn copying_nothing_or_pasting_nothing_is_an_error() {
        let mut editor = three_node_way();
        assert!(Clipboard::copy(&editor.data, &[]).is_err());
        assert!(Clipboard::copy(&editor.data, &[Primitive::Node(999)]).is_err());
        let empty = Clipboard::default();
        assert!(empty.is_empty());
        assert!(editor.paste(&empty, (0.0, 0.0)).is_err());
    }

    #[test]
    fn deleting_a_segment_shortens_opens_or_splits_a_way() {
        // Shortening: a four-node open way loses its middle segment? No - both
        // parts stay real, so it is split.
        let mut editor = Editor::from_data(DataSet::default());
        let a = editor.add_node(0.0, 0.0).unwrap();
        let b = editor.add_node(0.0, 1.0).unwrap();
        let c = editor.add_node(0.0, 2.0).unwrap();
        let d = editor.add_node(0.0, 3.0).unwrap();
        let way = editor.add_way(&[a, b, c, d]).unwrap();
        editor
            .set_tag(Primitive::Way(way), "highway", Some("path"))
            .unwrap();

        let new_ways = editor.delete_way_segment(way, 1).unwrap();
        assert_eq!(new_ways.len(), 1);
        assert_eq!(editor.data.way(way).unwrap().nodes, vec![a, b]);
        let second = editor.data.way(new_ways[0]).unwrap();
        assert_eq!(second.nodes, vec![c, d]);
        assert_eq!(second.tags.get("highway"), Some("path"));

        assert!(editor.undo());
        assert_eq!(editor.data.way(way).unwrap().nodes, vec![a, b, c, d]);

        // Shortening at the end: only one part is a real way.
        editor.delete_way_segment(way, 2).unwrap();
        assert_eq!(editor.data.way(way).unwrap().nodes, vec![a, b, c]);
        assert!(editor.undo());

        // Opening a closed way.
        editor.remove_nodes_from_way(way, &[d]).unwrap();
        editor.extend_way_nodes(way, &[a], false).unwrap();
        assert!(editor.data.way(way).unwrap().is_closed());
        editor.delete_way_segment(way, 1).unwrap();
        let opened = editor.data.way(way).unwrap();
        assert!(!opened.is_closed());
        assert_eq!(opened.nodes, vec![c, a, b]);
        assert!(editor.undo());

        // A two-node way is deleted, its nodes stay.
        let lone = editor.add_way(&[a, b]).unwrap();
        let new_ways = editor.delete_way_segment(lone, 0).unwrap();
        assert!(new_ways.is_empty());
        assert!(editor.data.way(lone).unwrap().deleted);
        assert!(!editor.data.node(a).unwrap().deleted);
        assert!(editor.delete_way_segment(way, 9).is_err());
    }

    #[test]
    fn set_tags_applies_a_preset_as_one_undo_step() {
        let mut editor = three_node_way();
        let way = editor.data.way_ids().next().unwrap();
        editor
            .set_tag(Primitive::Way(way), "name", Some("Main"))
            .unwrap();
        let undo_before = editor.undo_len();
        let mut tags = Tags::new();
        tags.put("highway", "residential");
        tags.put("name", "Road");
        editor.set_tags(Primitive::Way(way), &tags).unwrap();
        assert_eq!(editor.undo_len(), undo_before + 1);
        let way_tags = &editor.data.way(way).unwrap().tags;
        assert_eq!(way_tags.get("highway"), Some("residential"));
        assert_eq!(way_tags.get("name"), Some("Road"));

        assert!(editor.undo());
        let way_tags = &editor.data.way(way).unwrap().tags;
        assert_eq!(way_tags.get("highway"), None);
        assert_eq!(way_tags.get("name"), Some("Main"));
        assert!(editor.set_tags(Primitive::Way(999), &tags).is_err());
        assert!(editor.set_tags(Primitive::Way(way), &Tags::new()).is_err());
    }

    #[test]
    fn set_tag_many_changes_all_as_one_undo_step() {
        let mut editor = three_node_way();
        let way = editor.data.way_ids().next().unwrap();
        let nodes = editor.data.way(way).unwrap().nodes.clone();
        let primitives = [
            Primitive::Way(way),
            Primitive::Node(nodes[0]),
            Primitive::Node(nodes[1]),
        ];
        let undo_before = editor.undo_len();
        editor
            .set_tag_many(&primitives, "source", Some("survey"))
            .unwrap();
        assert_eq!(editor.undo_len(), undo_before + 1);
        assert_eq!(
            editor.data.way(way).unwrap().tags.get("source"),
            Some("survey")
        );
        assert_eq!(
            editor.data.node(nodes[0]).unwrap().tags.get("source"),
            Some("survey")
        );
        assert!(editor.undo());
        assert_eq!(editor.data.way(way).unwrap().tags.get("source"), None);

        editor
            .set_tag_many(&primitives, "source", Some("survey"))
            .unwrap();
        editor.set_tag_many(&primitives, "source", None).unwrap();
        assert_eq!(editor.data.node(nodes[1]).unwrap().tags.get("source"), None);
        assert!(editor.set_tag_many(&[], "x", Some("y")).is_err());
        assert!(
            editor
                .set_tag_many(&[Primitive::Node(999)], "x", Some("y"))
                .is_err()
        );
    }

    #[test]
    fn relation_member_commands_are_undoable() {
        let mut editor = three_node_way();
        let way = editor.data.way_ids().next().unwrap();
        let node = editor.data.way(way).unwrap().nodes[0];
        let relation = editor
            .add_relation(
                &[Member {
                    kind: "way".into(),
                    id: way,
                    role: "outer".into(),
                }],
                &Tags::new(),
            )
            .unwrap();

        editor
            .add_relation_members(
                relation,
                &[Member {
                    kind: "node".into(),
                    id: node,
                    role: String::new(),
                }],
                Some(0),
            )
            .unwrap();
        assert_eq!(editor.data.relation(relation).unwrap().members.len(), 2);
        assert_eq!(
            editor.data.relation(relation).unwrap().members[0].kind,
            "node"
        );

        editor
            .set_relation_member_role(relation, 0, "label")
            .unwrap();
        assert_eq!(
            editor.data.relation(relation).unwrap().members[0].role,
            "label"
        );

        editor.move_relation_member(relation, 0, 1).unwrap();
        assert_eq!(
            editor.data.relation(relation).unwrap().members[1].kind,
            "node"
        );

        editor.remove_relation_members(relation, &[1]).unwrap();
        assert_eq!(editor.data.relation(relation).unwrap().members.len(), 1);

        assert!(editor.undo());
        assert_eq!(editor.data.relation(relation).unwrap().members.len(), 2);
        assert!(editor.undo());
        assert_eq!(
            editor.data.relation(relation).unwrap().members[0].kind,
            "node"
        );
        assert!(editor.undo());
        assert_eq!(editor.data.relation(relation).unwrap().members[0].role, "");

        // A member type change is one undoable command.
        editor.set_relation_member_type(relation, 0, "way").unwrap();
        assert_eq!(
            editor.data.relation(relation).unwrap().members[0].kind,
            "way"
        );
        assert!(editor.undo());
        assert_eq!(
            editor.data.relation(relation).unwrap().members[0].kind,
            "node"
        );

        // Reordering the members is one undoable command too.
        editor.reorder_relation_members(relation, &[1, 0]).unwrap();
        assert_eq!(
            editor.data.relation(relation).unwrap().members[0].kind,
            "way"
        );
        assert!(editor.undo());
        assert_eq!(
            editor.data.relation(relation).unwrap().members[0].kind,
            "node"
        );
        assert!(editor.reorder_relation_members(relation, &[0]).is_err());
        assert!(editor.reorder_relation_members(relation, &[0, 0]).is_err());
        assert!(editor.set_relation_member_type(relation, 0, "area").is_err());
        assert!(editor.set_relation_member_type(relation, 9, "way").is_err());

        // Validation.
        assert!(editor.remove_relation_members(relation, &[9]).is_err());
        assert!(editor.move_relation_member(relation, 0, 9).is_err());
        assert!(editor.set_relation_member_role(relation, 9, "x").is_err());
        assert!(
            editor
                .add_relation_members(
                    relation,
                    &[Member {
                        kind: "way".into(),
                        id: 999,
                        role: String::new()
                    }],
                    None,
                )
                .is_err()
        );

        // The by-id variant accepts a member that is not downloaded, and is
        // still one undoable command.
        let missing = Member {
            kind: "node".into(),
            id: 999,
            role: "label".into(),
        };
        let before = editor.data.relation(relation).unwrap().members.len();
        editor
            .add_relation_member_refs(relation, &[missing.clone()], None)
            .unwrap();
        let members = &editor.data.relation(relation).unwrap().members;
        assert_eq!(members.len(), before + 1);
        assert_eq!(members.last(), Some(&missing));
        assert!(editor.data.node(999).is_none(), "the member stays incomplete");
        assert!(editor.undo());
        assert_eq!(editor.data.relation(relation).unwrap().members.len(), before);
        assert!(
            editor
                .add_relation_member_refs(
                    relation,
                    &[Member {
                        kind: "area".into(),
                        id: 1,
                        role: String::new()
                    }],
                    None,
                )
                .is_err()
        );
    }

    #[test]
    fn the_relation_index_follows_membership_edits_and_relation_lifecycle() {
        use crate::relation_index::ParentRelation;

        let mut editor = three_node_way();
        let way = editor.data.way_ids().next().unwrap();
        let node = editor.data.way(way).unwrap().nodes[0];
        let parent = editor
            .add_relation(
                &[Member {
                    kind: "way".into(),
                    id: way,
                    role: "outer".into(),
                }],
                &Tags::new(),
            )
            .unwrap();
        let child = editor
            .add_relation(
                &[Member {
                    kind: "relation".into(),
                    id: parent,
                    role: "sub".into(),
                }],
                &Tags::new(),
            )
            .unwrap();
        assert_eq!(
            editor.parents_of(Primitive::Way(way)),
            [ParentRelation {
                relation: parent,
                role: "outer".into()
            }]
        );
        assert_eq!(
            editor.parents_of(Primitive::Relation(parent)),
            [ParentRelation {
                relation: child,
                role: "sub".into()
            }]
        );

        // Adding a member updates the index.
        editor
            .add_relation_members(
                parent,
                &[Member {
                    kind: "node".into(),
                    id: node,
                    role: "label".into(),
                }],
                None,
            )
            .unwrap();
        assert_eq!(
            editor.parents_of(Primitive::Node(node)),
            [ParentRelation {
                relation: parent,
                role: "label".into()
            }]
        );

        // A role change shows the new role.
        editor.set_relation_member_role(parent, 1, "stop").unwrap();
        assert_eq!(editor.parents_of(Primitive::Node(node))[0].role, "stop");

        // Undo restores both the membership and the index.
        assert!(editor.undo());
        assert_eq!(editor.parents_of(Primitive::Node(node))[0].role, "label");
        assert!(editor.undo());
        assert!(editor.parents_of(Primitive::Node(node)).is_empty());

        // Removing a membership drops it from both directions.
        editor.remove_relation_members(parent, &[0]).unwrap();
        assert!(editor.parents_of(Primitive::Way(way)).is_empty());
        assert!(editor.members_of(parent).is_empty());

        // Deleting a relation drops it as a parent and its members.
        editor
            .delete_detaching(&[Primitive::Relation(child)], false)
            .unwrap();
        assert!(editor.parents_of(Primitive::Relation(parent)).is_empty());

        // An unrelated bulk update still bumps the revision the cache keys on.
        let revision = editor.revision();
        editor.apply_undoable("Bulk", |_| {});
        assert_eq!(editor.revision(), revision + 1);
    }

    #[test]
    fn orthogonalize_way_squares_corners() {
        let mut editor = Editor::default();
        // A slanted quadrilateral.
        let ids: Vec<i64> = [(0.0, 0.0), (0.0, 0.002), (0.0015, 0.0022), (0.0018, 0.0002)]
            .iter()
            .map(|(lat, lon)| editor.add_node(*lat, *lon).unwrap())
            .collect();
        let way = editor
            .add_way(&[ids[0], ids[1], ids[2], ids[3], ids[0]])
            .unwrap();
        let original = editor.data.way(way).unwrap().nodes.clone();
        let undo_before = editor.undo_len();
        let moved = editor.orthogonalize_way(way).unwrap();
        assert!(moved >= 2);
        assert_eq!(editor.undo_len(), undo_before + 1);
        let after = editor.data.way(way).unwrap().nodes.clone();
        assert!(editor.data.way(way).unwrap().is_closed());
        assert_eq!(after.first(), after.last());
        // Every pair of consecutive segments meets at a right angle.
        let scale = editor.data.node(ids[0]).unwrap().lat.to_radians().cos();
        let point = |id: i64| {
            let n = editor.data.node(id).unwrap();
            (n.lon * scale, n.lat)
        };
        for index in 1..after.len() - 1 {
            let a = point(after[index - 1]);
            let b = point(after[index]);
            let c = point(after[index + 1]);
            let (u, v) = ((b.0 - a.0, b.1 - a.1), (c.0 - b.0, c.1 - b.1));
            let dot = u.0 * v.0 + u.1 * v.1;
            let lengths = (u.0.hypot(u.1) * v.0.hypot(v.1)).max(1e-15);
            assert!(
                (dot / lengths).abs() < 1e-6,
                "corner {index} is a right angle"
            );
        }
        assert!(editor.undo());
        assert_eq!(editor.data.way(way).unwrap().nodes, original);
    }

    #[test]
    fn create_circle_from_two_nodes_uses_them_as_diameter() {
        let mut editor = Editor::default();
        let a = editor.add_node(0.0, 0.0).unwrap();
        let b = editor.add_node(0.0, 0.002).unwrap();
        let undo_before = editor.undo_len();
        let way = editor.create_circle(&[a, b], None).unwrap();
        assert_eq!(editor.undo_len(), undo_before + 1);
        let circle = editor.data.way(way).unwrap();
        assert!(circle.is_closed());
        assert!(
            circle.nodes.len() >= 7,
            "at least six nodes plus the closure"
        );
        let center: (f64, f64) = (0.0, 0.001);
        let radius = 0.001;
        for id in &circle.nodes {
            let n = editor.data.node(*id).unwrap();
            let scale = center.0.to_radians().cos();
            let distance =
                ((n.lat - center.0).powi(2) + ((n.lon - center.1) * scale).powi(2)).sqrt();
            assert!((distance - radius).abs() < 1e-9, "{distance} vs {radius}");
        }
        assert!(circle.nodes.contains(&a));
        assert!(circle.nodes.contains(&b));
    }

    #[test]
    fn create_circle_through_three_nodes_is_their_circumcircle() {
        let mut editor = Editor::default();
        let input = [(0.0, 0.0), (0.0, 0.002), (0.002, 0.001)];
        let ids: Vec<i64> = input
            .iter()
            .map(|(lat, lon)| editor.add_node(*lat, *lon).unwrap())
            .collect();
        let way = editor.create_circle(&ids, None).unwrap();
        let circle = editor.data.way(way).unwrap();
        for id in &ids {
            assert!(circle.nodes.contains(id));
        }
        // Center of the circumcircle in the same local planar frame.
        let scale = (input
            .iter()
            .map(|(lat, _)| lat.to_radians().cos())
            .sum::<f64>()
            / input.len() as f64)
            .max(1e-6);
        let (ax, ay) = (input[0].1 * scale, input[0].0);
        let (bx, by) = (input[1].1 * scale, input[1].0);
        let (cx, cy) = (input[2].1 * scale, input[2].0);
        let d = 2.0 * (ax * (by - cy) + bx * (cy - ay) + cx * (ay - by));
        let a2 = ax * ax + ay * ay;
        let b2 = bx * bx + by * by;
        let c2 = cx * cx + cy * cy;
        let center = (
            (a2 * (cx - bx) + b2 * (ax - cx) + c2 * (bx - ax)) / d,
            (a2 * (by - cy) + b2 * (cy - ay) + c2 * (ay - by)) / d,
        );
        let radius = {
            let n = editor.data.node(circle.nodes[0]).unwrap();
            ((n.lat - center.0).powi(2) + ((n.lon * scale) - center.1).powi(2)).sqrt()
        };
        for id in &circle.nodes {
            let n = editor.data.node(*id).unwrap();
            let distance =
                ((n.lat - center.0).powi(2) + ((n.lon * scale) - center.1).powi(2)).sqrt();
            assert!((distance - radius).abs() < 1e-9);
        }
    }

    #[test]
    fn create_circle_can_replace_a_way_and_validates() {
        let mut editor = Editor::default();
        let a = editor.add_node(0.0, 0.0).unwrap();
        let b = editor.add_node(0.0, 0.002).unwrap();
        let c = editor.add_node(0.001, 0.001).unwrap();
        let way = editor.add_way(&[a, b, c]).unwrap();
        editor
            .set_tag(Primitive::Way(way), "building", Some("yes"))
            .unwrap();
        let nodes = editor.data.way(way).unwrap().nodes.clone();
        let replaced = editor.create_circle(&nodes, Some(way)).unwrap();
        assert_eq!(replaced, way);
        let target = editor.data.way(way).unwrap();
        assert_eq!(target.tags.get("building"), Some("yes"));
        assert!(target.is_closed());
        assert!(target.nodes.len() > 3);
        assert!(editor.undo());
        assert_eq!(editor.data.way(way).unwrap().nodes, nodes);
        assert!(editor.create_circle(&[nodes[0]], None).is_err());
    }

    #[test]
    fn align_in_line_puts_nodes_on_the_longest_axis() {
        let mut editor = Editor::default();
        let a = editor.add_node(0.0, 0.0).unwrap();
        let b = editor.add_node(0.002, 0.001).unwrap();
        let c = editor.add_node(0.001, 0.003).unwrap();
        let d = editor.add_node(0.004, 0.004).unwrap();
        let undo_before = editor.undo_len();
        let moved = editor.align_in_line(&[a, b, c, d]).unwrap();
        assert!(moved >= 2, "the off-line nodes move");
        assert_eq!(editor.undo_len(), undo_before + 1);
        let (ay, ax) = {
            let n = editor.data.node(a).unwrap();
            (n.lat, n.lon)
        };
        let (by, bx) = {
            let n = editor.data.node(d).unwrap();
            (n.lat, n.lon)
        };
        for node in [b, c] {
            let n = editor.data.node(node).unwrap();
            let cross = (by - ay) * (n.lon - ax) - (bx - ax) * (n.lat - ay);
            assert!(cross.abs() < 1e-9, "node {node} is on the line: {cross}");
        }
        assert!(editor.undo());
        assert_eq!(editor.data.node(c).unwrap().lon, 0.003);
        assert!(editor.align_in_line(&[a, b]).is_err());
    }

    #[test]
    fn align_in_circle_keeps_angles_and_equalizes_radius() {
        let mut editor = Editor::default();
        let ids: Vec<i64> = [(0.0, 0.0), (0.002, 0.0), (0.002, 0.001), (0.001, 0.002)]
            .iter()
            .map(|(lat, lon)| editor.add_node(*lat, *lon).unwrap())
            .collect();
        let before: Vec<(f64, f64)> = ids
            .iter()
            .map(|id| {
                let n = editor.data.node(*id).unwrap();
                east_north(n.lat, n.lon)
            })
            .collect();
        let undo_before = editor.undo_len();
        let moved = editor.align_in_circle(&ids).unwrap();
        assert!(moved > 0);
        assert_eq!(editor.undo_len(), undo_before + 1);
        let projected: Vec<(i64, f64, f64)> = ids
            .iter()
            .map(|id| {
                let n = editor.data.node(*id).unwrap();
                let (east, north) = east_north(n.lat, n.lon);
                (*id, east, north)
            })
            .collect();
        let (center_east, center_north) = circle_center(&projected).unwrap();
        let radii: Vec<f64> = projected
            .iter()
            .map(|(_, east, north)| {
                ((east - center_east).powi(2) + (north - center_north).powi(2)).sqrt()
            })
            .collect();
        let mean = radii.iter().sum::<f64>() / 4.0;
        for radius in &radii {
            assert!(
                (radius - mean).abs() < 1e-6,
                "all on one circle: {radius} vs {mean}"
            );
        }
        // JOSM keeps every node's angle around the center and only changes the radius.
        for ((_, east, north), (before_east, before_north)) in projected.iter().zip(&before) {
            let angle = (north - center_north).atan2(east - center_east);
            let before_angle = (before_north - center_north).atan2(before_east - center_east);
            assert!((angle - before_angle).abs() < 1e-9, "{angle} vs {before_angle}");
        }
        assert!(editor.align_in_circle(&ids[..2]).is_err());
    }

    #[test]
    fn parallel_way_copies_nodes_and_tags() {
        let mut editor = three_node_way();
        let way = editor.data.way_ids().next().unwrap();
        editor
            .set_tag(Primitive::Way(way), "highway", Some("residential"))
            .unwrap();
        let original = editor.data.way(way).unwrap().nodes.clone();
        let undo_before = editor.undo_len();
        let parallel = editor.parallel_way(way, 0.001, 0.002).unwrap();
        assert_eq!(editor.undo_len(), undo_before + 1);
        let copy = editor.data.way(parallel).unwrap();
        assert_eq!(copy.tags.get("highway"), Some("residential"));
        assert_eq!(copy.nodes.len(), original.len());
        for (old, new) in original.iter().zip(&copy.nodes) {
            let old = editor.data.node(*old).unwrap();
            let new = editor.data.node(*new).unwrap();
            assert!((new.lat - old.lat - 0.001).abs() < 1e-12);
            assert!((new.lon - old.lon - 0.002).abs() < 1e-12);
        }
        assert!(editor.undo());
        assert!(editor.data.way(parallel).is_none());
        assert!(editor.parallel_way(way, 0.0, 0.0).is_err());
    }

    #[test]
    fn parallel_closed_way_reuses_the_repeated_node() {
        let mut editor = three_node_way();
        let way = editor.data.way_ids().next().unwrap();
        let first = editor.data.way(way).unwrap().nodes[0];
        editor.extend_way_nodes(way, &[first], false).unwrap();
        assert!(editor.data.way(way).unwrap().is_closed());
        let parallel = editor.parallel_way(way, 0.001, 0.0).unwrap();
        let copy = editor.data.way(parallel).unwrap();
        assert!(copy.is_closed());
        assert_eq!(copy.nodes.len(), editor.data.way(way).unwrap().nodes.len());
    }

    #[test]
    fn extruding_a_segment_turns_a_line_into_a_rectangle() {
        let mut editor = three_node_way();
        let way = editor.data.way_ids().next().unwrap();
        let before = editor.data.way(way).unwrap().nodes.clone();
        let undo_before = editor.undo_len();
        let (first, second) = editor.extrude_segment(way, 0, 0.001, 0.002).unwrap();
        assert_eq!(editor.undo_len(), undo_before + 1);
        assert_eq!(
            editor.data.way(way).unwrap().nodes,
            vec![before[0], first, second, before[1], before[2]]
        );
        assert!((editor.data.node(first).unwrap().lat - 0.001).abs() < 1e-12);
        assert!((editor.data.node(first).unwrap().lon - 0.002).abs() < 1e-12);

        assert!(editor.undo());
        assert_eq!(editor.data.way(way).unwrap().nodes, before);

        assert!(editor.extrude_segment(way, 9, 0.1, 0.1).is_err());
        assert!(editor.extrude_segment(way, 0, 0.0, 0.0).is_err());
    }

    #[test]
    fn extruding_the_only_segment_closes_the_way() {
        let mut editor = Editor::default();
        let a = editor.add_node(0.0, 0.0).unwrap();
        let b = editor.add_node(0.0, 1.0).unwrap();
        let way = editor.add_way(&[a, b]).unwrap();
        let (first, second) = editor.extrude_segment(way, 0, 0.001, 0.0).unwrap();
        let nodes = editor.data.way(way).unwrap().nodes.clone();
        assert_eq!(nodes, vec![a, first, second, b, a]);
        assert!(editor.data.way(way).unwrap().is_closed());
    }

    #[test]
    fn extruding_a_closed_way_wrap_segment_keeps_it_closed() {
        let mut editor = three_node_way();
        let way = editor.data.way_ids().next().unwrap();
        let nodes = editor.data.way(way).unwrap().nodes.clone();
        editor.extend_way_nodes(way, &[nodes[0]], false).unwrap();
        let closed = editor.data.way(way).unwrap().nodes.clone();
        assert!(editor.data.way(way).unwrap().is_closed());
        let last_segment = closed.len() - 2;
        let (first, second) = editor
            .extrude_segment(way, last_segment, 0.001, 0.001)
            .unwrap();
        let after = editor.data.way(way).unwrap().nodes.clone();
        assert_eq!(after[after.len() - 3], first);
        assert_eq!(after[after.len() - 2], second);
        assert_eq!(after.last(), after.first());
    }

    #[test]
    fn move_nodes_is_one_undo_step_and_validates_input() {
        let mut editor = three_node_way();
        let way = editor.data.way_ids().next().unwrap();
        let nodes = editor.data.way(way).unwrap().nodes.clone();
        let undo_before = editor.undo_len();
        editor
            .move_nodes(&[(nodes[0], 10.0, 20.0), (nodes[1], 11.0, 21.0)])
            .unwrap();
        assert_eq!(editor.undo_len(), undo_before + 1);
        assert_eq!(editor.data.node(nodes[0]).unwrap().lat, 10.0);
        assert_eq!(editor.data.node(nodes[1]).unwrap().lon, 21.0);

        assert!(editor.undo());
        assert_eq!(editor.data.node(nodes[0]).unwrap().lat, 0.0);

        assert!(editor.move_nodes(&[]).is_err());
        assert!(editor.move_nodes(&[(999, 1.0, 1.0)]).is_err());
    }

    #[test]
    fn extending_with_many_nodes_is_one_undo_step() {
        let mut editor = three_node_way();
        let way = editor.data.way_ids().next().unwrap();
        let before = editor.data.way(way).unwrap().nodes.clone();
        let x = editor.add_node(3.0, 3.0).unwrap();
        let y = editor.add_node(4.0, 4.0).unwrap();
        let undo_before = editor.undo_len();

        editor.extend_way_nodes(way, &[x, y], false).unwrap();
        assert_eq!(editor.undo_len(), undo_before + 1);
        assert_eq!(
            editor.data.way(way).unwrap().nodes,
            [before, vec![x, y]].concat()
        );

        editor.extend_way_nodes(way, &[x], true).unwrap();
        assert_eq!(editor.data.way(way).unwrap().nodes.first(), Some(&x));
    }

    #[test]
    fn create_multipolygon_guesses_roles_and_moves_outer_tags() {
        let mut editor = Editor::default();
        let o1 = editor.add_node(0.0, 0.0).unwrap();
        let o2 = editor.add_node(0.0, 0.004).unwrap();
        let o3 = editor.add_node(0.004, 0.004).unwrap();
        let o4 = editor.add_node(0.004, 0.0).unwrap();
        let outer = editor.add_way(&[o1, o2, o3, o4, o1]).unwrap();
        editor
            .set_tags(Primitive::Way(outer), &{
                let mut tags = Tags::new();
                tags.put("building", "yes");
                tags.put("name", "Block");
                tags.put("source", "survey");
                tags
            })
            .unwrap();
        let i1 = editor.add_node(0.001, 0.001).unwrap();
        let i2 = editor.add_node(0.001, 0.002).unwrap();
        let i3 = editor.add_node(0.002, 0.002).unwrap();
        let i4 = editor.add_node(0.002, 0.001).unwrap();
        let inner = editor.add_way(&[i1, i2, i3, i4, i1]).unwrap();

        let relation = editor.create_multipolygon(&[inner, outer]).unwrap();
        let relation_data = editor.data.relation(relation).unwrap();
        assert_eq!(relation_data.tags.get("type"), Some("multipolygon"));
        assert_eq!(relation_data.tags.get("building"), Some("yes"));
        assert_eq!(relation_data.tags.get("name"), Some("Block"));
        assert_eq!(
            relation_data.tags.get("source"),
            None,
            "linear tags stay on the way"
        );
        assert_eq!(
            relation_data.members,
            vec![
                Member {
                    kind: "way".to_owned(),
                    id: outer,
                    role: "outer".to_owned()
                },
                Member {
                    kind: "way".to_owned(),
                    id: inner,
                    role: "inner".to_owned()
                },
            ]
        );
        assert_eq!(editor.data.way(outer).unwrap().tags.get("building"), None);
        assert_eq!(
            editor.data.way(outer).unwrap().tags.get("source"),
            Some("survey")
        );

        assert!(editor.undo());
        assert_eq!(
            editor.data.way(outer).unwrap().tags.get("building"),
            Some("yes")
        );
        assert!(editor.data.relation(relation).is_none());
    }

    #[test]
    fn update_multipolygon_recomputes_roles_and_drops_non_way_members() {
        let mut editor = Editor::default();
        let o1 = editor.add_node(0.0, 0.0).unwrap();
        let o2 = editor.add_node(0.0, 0.004).unwrap();
        let o3 = editor.add_node(0.004, 0.004).unwrap();
        let o4 = editor.add_node(0.004, 0.0).unwrap();
        let outer = editor.add_way(&[o1, o2, o3, o4, o1]).unwrap();
        let i1 = editor.add_node(0.001, 0.001).unwrap();
        let i2 = editor.add_node(0.001, 0.002).unwrap();
        let i3 = editor.add_node(0.002, 0.002).unwrap();
        let i4 = editor.add_node(0.002, 0.001).unwrap();
        let inner = editor.add_way(&[i1, i2, i3, i4, i1]).unwrap();
        let relation = editor.create_multipolygon(&[outer, inner]).unwrap();
        // Conflicting values stay where they are; the relation keeps its own.
        editor
            .set_tag(Primitive::Way(outer), "name", Some("Way"))
            .unwrap();
        editor
            .set_tag(Primitive::Relation(relation), "name", Some("Relation"))
            .unwrap();

        // Wrong roles and a node member, as an old or hand-edited relation.
        {
            let data = editor.data.relation_mut(relation).unwrap();
            for member in &mut data.members {
                member.role = if member.role == "outer" {
                    "inner".to_owned()
                } else {
                    "outer".to_owned()
                };
            }
            data.members.push(Member {
                kind: "node".to_owned(),
                id: o1,
                role: "label".to_owned(),
            });
        }

        let members = editor.update_multipolygon(relation, &[]).unwrap();
        assert_eq!(members, 2);
        let data = editor.data.relation(relation).unwrap();
        assert_eq!(data.tags.get("name"), Some("Relation"));
        assert_eq!(
            editor.data.way(outer).unwrap().tags.get("name"),
            Some("Way"),
            "a conflicting way tag is not removed"
        );
        assert_eq!(
            data.members,
            vec![
                Member {
                    kind: "way".to_owned(),
                    id: outer,
                    role: "outer".to_owned()
                },
                Member {
                    kind: "way".to_owned(),
                    id: inner,
                    role: "inner".to_owned()
                },
            ],
            "roles are fixed, the node member is gone and the order kept"
        );

        // A second run is a no-op.
        assert_eq!(editor.update_multipolygon(relation, &[]).unwrap(), 0);

        // A selected closed way outside the relation is added as an outer.
        let n1 = editor.add_node(0.010, 0.010).unwrap();
        let n2 = editor.add_node(0.010, 0.014).unwrap();
        let n3 = editor.add_node(0.014, 0.014).unwrap();
        let n4 = editor.add_node(0.014, 0.010).unwrap();
        let added = editor.add_way(&[n1, n2, n3, n4, n1]).unwrap();
        assert_eq!(editor.update_multipolygon(relation, &[added]).unwrap(), 3);
        assert!(editor
            .data
            .relation(relation)
            .unwrap()
            .members
            .iter()
            .any(|member| member.id == added && member.role == "outer"));
    }

    #[test]
    fn update_multipolygon_rejects_a_non_multipolygon_or_open_way() {
        let mut editor = Editor::default();
        let a = editor.add_node(0.0, 0.0).unwrap();
        let b = editor.add_node(0.0, 0.001).unwrap();
        let open = editor.add_way(&[a, b]).unwrap();
        let relation = editor
            .add_relation(
                &[Member {
                    kind: "way".to_owned(),
                    id: open,
                    role: "outer".to_owned(),
                }],
                &Tags::new(),
            )
            .unwrap();
        assert!(editor.update_multipolygon(relation, &[]).is_err());

        let c = editor.add_node(0.001, 0.001).unwrap();
        let closed = editor.add_way(&[a, b, c, a]).unwrap();
        editor
            .set_tag(
                Primitive::Relation(relation),
                "type",
                Some("multipolygon"),
            )
            .unwrap();
        assert!(editor.update_multipolygon(relation, &[closed]).is_err());
        assert!(editor.update_multipolygon(relation, &[]).is_err());
        assert!(editor.update_multipolygon(999, &[]).is_err());
    }

    #[test]
    fn create_multipolygon_rejects_open_or_member_ways() {
        let mut editor = Editor::default();
        let a = editor.add_node(0.0, 0.0).unwrap();
        let b = editor.add_node(0.0, 0.001).unwrap();
        let open = editor.add_way(&[a, b]).unwrap();
        assert!(editor.create_multipolygon(&[open]).is_err());

        let c = editor.add_node(0.001, 0.001).unwrap();
        let closed = editor.add_way(&[a, b, c, a]).unwrap();
        editor.create_multipolygon(&[closed]).unwrap();
        let error = editor.create_multipolygon(&[closed]).unwrap_err();
        assert!(error.to_string().contains("already"), "{error}");
    }

    /// A closed square way from its four corners, tagged with `tags`.
    fn square(editor: &mut Editor, lat: f64, lon: f64, size: f64, tags: &Tags) -> i64 {
        let a = editor.add_node(lat, lon).unwrap();
        let b = editor.add_node(lat, lon + size).unwrap();
        let c = editor.add_node(lat + size, lon + size).unwrap();
        let d = editor.add_node(lat + size, lon).unwrap();
        let way = editor.add_way(&[a, b, c, d, a]).unwrap();
        if !tags.is_empty() {
            editor.set_tags(Primitive::Way(way), tags).unwrap();
        }
        way
    }

    #[test]
    fn joining_adjacent_areas_removes_the_shared_edge() {
        let mut editor = Editor::default();
        let mut tags = Tags::new();
        tags.put("building", "yes");
        // Two squares sharing the edge b-c (the same node ids).
        let a = editor.add_node(0.0, 0.0).unwrap();
        let b = editor.add_node(0.0, 0.002).unwrap();
        let c = editor.add_node(0.002, 0.002).unwrap();
        let d = editor.add_node(0.002, 0.0).unwrap();
        let e = editor.add_node(0.0, 0.004).unwrap();
        let f = editor.add_node(0.002, 0.004).unwrap();
        let left = editor.add_way(&[a, b, c, d, a]).unwrap();
        let right = editor.add_way(&[b, e, f, c, b]).unwrap();
        editor.set_tags(Primitive::Way(left), &tags).unwrap();
        editor.set_tags(Primitive::Way(right), &tags).unwrap();
        let undo_before = editor.undo_len();
        let report = editor.join_areas(&[left, right], &[]).unwrap();
        assert_eq!(editor.undo_len(), undo_before + 1);
        assert_eq!(report.relation, None, "one outer ring needs no relation");
        assert_eq!(report.ways.len(), 1);
        let way = editor.data.way(report.ways[0]).unwrap();
        assert!(way.is_closed());
        assert_eq!(way.nodes.len(), 7, "six distinct corners plus the closure");
        assert_eq!(way.tags.get("building"), Some("yes"));
        assert!(
            editor
                .data
                .way(left)
                .is_none_or(|old| old.deleted || old.id == way.id)
        );
        assert!(
            editor
                .data
                .way(right)
                .is_none_or(|old| old.deleted || old.id == way.id)
        );
        assert!(editor.undo());
        assert!(!editor.data.way(left).unwrap().deleted);
        assert!(!editor.data.way(right).unwrap().deleted);
    }

    #[test]
    fn joining_nested_areas_without_intersection_changes_nothing() {
        let mut editor = Editor::default();
        let mut tags = Tags::new();
        tags.put("building", "yes");
        let outer = square(&mut editor, 0.0, 0.0, 0.004, &tags);
        let mut inner_tags = Tags::new();
        inner_tags.put("landuse", "grass");
        let inner = square(&mut editor, 0.001, 0.001, 0.002, &inner_tags);
        // JOSM's testJoin: no shared node and no crossing segment, so nothing is joined.
        let error = editor.join_areas(&[outer, inner], &[]).unwrap_err();
        assert!(
            error.to_string().contains("No intersection found"),
            "{error}"
        );
        assert!(editor.data.relation_ids().next().is_none());
        assert!(!editor.data.way(outer).unwrap().deleted);
        assert!(!editor.data.way(inner).unwrap().deleted);
    }

    #[test]
    fn joining_nested_touching_areas_creates_a_multipolygon() {
        let mut editor = Editor::default();
        let mut tags = Tags::new();
        tags.put("building", "yes");
        // Outer square a,b,c,d and an inner square sharing the node a.
        let a = editor.add_node(0.0, 0.0).unwrap();
        let b = editor.add_node(0.0, 0.004).unwrap();
        let c = editor.add_node(0.004, 0.004).unwrap();
        let d = editor.add_node(0.004, 0.0).unwrap();
        let outer = editor.add_way(&[a, b, c, d, a]).unwrap();
        let e = editor.add_node(0.001, 0.001).unwrap();
        let f = editor.add_node(0.001, 0.002).unwrap();
        let g = editor.add_node(0.002, 0.002).unwrap();
        let h = editor.add_node(0.002, 0.001).unwrap();
        let inner = editor.add_way(&[a, e, f, g, h, a]).unwrap();
        editor.set_tags(Primitive::Way(outer), &tags).unwrap();
        let mut inner_tags = Tags::new();
        inner_tags.put("landuse", "grass");
        editor.set_tags(Primitive::Way(inner), &inner_tags).unwrap();

        let report = editor.join_areas(&[outer, inner], &[]).unwrap();
        let relation_id = report.relation.expect("a multipolygon is needed");
        let relation = editor.data.relation(relation_id).unwrap();
        assert_eq!(relation.tags.get("type"), Some("multipolygon"));
        assert_eq!(relation.tags.get("building"), Some("yes"));
        let outer_member = relation
            .members
            .iter()
            .find(|member| member.role == "outer")
            .expect("outer member");
        let inner_member = relation
            .members
            .iter()
            .find(|member| member.role == "inner")
            .expect("inner member");
        assert!(editor.data.way(outer_member.id).unwrap().is_closed());
        assert!(editor.data.way(inner_member.id).unwrap().is_closed());
        assert_eq!(
            editor
                .data
                .way(outer_member.id)
                .unwrap()
                .tags
                .get("building"),
            None
        );
        assert!(
            editor.data.way(inner_member.id).unwrap().tags.is_empty(),
            "inner tags are stripped"
        );
    }

    #[test]
    fn joining_rejects_open_ways() {
        let mut editor = Editor::default();
        let a = editor.add_node(0.0, 0.0).unwrap();
        let b = editor.add_node(0.0, 0.001).unwrap();
        let open = editor.add_way(&[a, b]).unwrap();
        let error = editor.join_areas(&[open], &[]).unwrap_err();
        assert!(error.to_string().contains("not closed"), "{error}");
    }

    /// Mirrors JOSM's `ReverseWayTagCorrectorTest.testTagSwitch`.
    #[test]
    fn switches_directional_tags_like_josm() {
        let check = |key: &str, value: &str, expected: (&str, &str)| {
            assert_eq!(
                switch_tag(key, value),
                (expected.0.to_string(), expected.1.to_string())
            );
        };
        check("oneway", "yes", ("oneway", "-1"));
        check("oneway", "true", ("oneway", "-1"));
        check("oneway", "-1", ("oneway", "yes"));
        check("oneway", "no", ("oneway", "no"));
        check("incline", "up", ("incline", "down"));
        check("incline", "down", ("incline", "up"));
        check("incline", "+0%", ("incline", "0%"));
        check("incline", ".1%", ("incline", "-.1%"));
        check("incline", "-10.0%", ("incline", "10.0%"));
        check("incline", "0,6°", ("incline", "-0.6°"));
        check("direction", "forward", ("direction", "backward"));
        check(
            "cycleway:left:oneway",
            "-1",
            ("cycleway:right:oneway", "yes"),
        );
        check("turn:forward", "right", ("turn:backward", "right"));
        check(
            "change:forward",
            "not_right",
            ("change:backward", "not_right"),
        );
        check(
            "turn:lanes:forward",
            "left|right",
            ("turn:lanes:backward", "left|right"),
        );
        check("forward", "something", ("backward", "something"));
        check("something", "up:suffix", ("something", "down:suffix"));
        check("type", "drawdown", ("type", "drawdown"));
        check("name", "left", ("name", "left"));
        check("name:left", "x", ("name:left", "x"));
    }

    #[test]
    fn merging_a_download_keeps_local_edits_and_is_undoable() {
        let untouched = 10;
        let edited = 11;
        let mut data = DataSet::default();
        data.insert_node(Node::new(untouched, 1.0, 1.0));
        data.insert_node(Node::new(edited, 2.0, 2.0));
        let mut editor = Editor::from_data(data);
        editor.move_node(edited, 2.5, 2.5).unwrap();

        let mut download = DataSet::default();
        let mut server_untouched = Node::new(untouched, 1.5, 1.5);
        server_untouched.meta.version = 4;
        download.insert_node(server_untouched);
        let mut server_edited = Node::new(edited, 2.0, 2.0);
        server_edited.meta.version = 4;
        download.insert_node(server_edited);
        download.insert_node(Node::new(999, 9.0, 9.0));

        let report = editor.merge_download(&download).unwrap();
        assert_eq!(report.added, 1);
        assert_eq!(report.updated, 1);
        assert_eq!(report.kept_local, vec![Primitive::Node(edited)]);
        assert_eq!(editor.data.node(untouched).unwrap().lat, 1.5);
        assert_eq!(editor.data.node(untouched).unwrap().meta.version, 4);
        assert_eq!(editor.data.node(edited).unwrap().lat, 2.5);
        assert!(editor.data.node(999).is_some());

        editor.undo();
        assert!(editor.data.node(999).is_none());
        assert_eq!(editor.data.node(untouched).unwrap().lat, 1.0);
    }

    fn versioned_node(id: i64, lat: f64, lon: f64, version: u32) -> Node {
        let mut node = Node::new(id, lat, lon);
        node.meta.version = version;
        node
    }

    #[test]
    fn merging_a_layer_follows_josms_version_rules() {
        let mut data = DataSet::default();
        data.insert_node(versioned_node(1, 1.0, 1.0, 1));
        data.insert_node(versioned_node(2, 2.0, 2.0, 1));
        data.insert_way(Way::new(10));
        data.way_mut(10).unwrap().nodes = vec![1, 2];
        let mut editor = Editor::from_data(data);
        editor.move_node(2, 2.5, 2.5).unwrap();

        let mut source = DataSet::default();
        source.insert_node(versioned_node(1, 1.5, 1.5, 2));
        source.insert_node(versioned_node(2, 2.0, 2.0, 1));
        source.insert_node(versioned_node(3, 3.0, 3.0, 1));
        let mut way = Way::new(10);
        way.nodes = vec![1, 3];
        way.meta.version = 2;
        source.insert_way(way);

        let report = editor.merge_layer(&source).unwrap();
        assert_eq!(report.added, 1, "node 3 is new");
        assert_eq!(
            report.updated, 2,
            "node 1 and way 10 take the source version"
        );
        assert!(report.conflicts.is_empty());
        assert_eq!(editor.data.node(1).unwrap().lat, 1.5);
        assert_eq!(editor.data.node(1).unwrap().meta.version, 2);
        assert_eq!(
            editor.data.node(2).unwrap().lat,
            2.5,
            "the modified target stays"
        );
        assert!(editor.data.node(3).is_some());
        assert_eq!(editor.data.way(10).unwrap().nodes, vec![1, 3]);

        assert!(editor.undo());
        assert_eq!(editor.data.node(1).unwrap().lat, 1.0);
        assert!(editor.data.node(3).is_none());
        assert_eq!(editor.data.way(10).unwrap().nodes, vec![1, 2]);
    }

    #[test]
    fn merging_remaps_unsaved_ids() {
        let mut editor = Editor::default();
        let target_node = editor.add_node(0.0, 0.0).unwrap();
        assert_eq!(target_node, -1);

        let mut source = DataSet::default();
        source.insert_node(Node::new(-1, 5.0, 5.0));
        let mut way = Way::new(-1);
        way.nodes = vec![-1];
        source.insert_way(way);

        let report = editor.merge_layer(&source).unwrap();
        assert_eq!(report.added, 2);
        assert_eq!(editor.data.nodes.len(), 2);
        assert_eq!(editor.data.node(-2).unwrap().lat, 5.0);
        assert_eq!(editor.data.way(-1).unwrap().nodes, vec![-2]);
    }

    #[test]
    fn merging_reuses_an_equal_unsaved_primitive() {
        let mut editor = Editor::default();
        editor.add_node(5.0, 5.0).unwrap();

        let mut source = DataSet::default();
        source.insert_node(Node::new(-1, 5.0, 5.0));
        let report = editor.merge_layer(&source).unwrap();
        assert_eq!(report.added, 0);
        assert_eq!(editor.data.nodes.len(), 1);
    }

    #[test]
    fn merging_conflicting_versions_keeps_the_target() {
        let mut data = DataSet::default();
        data.insert_node(versioned_node(1, 9.0, 9.0, 2));
        let mut editor = Editor::from_data(data);
        editor.move_node(1, 9.5, 9.5).unwrap();

        let mut source = DataSet::default();
        let mut conflicting = versioned_node(1, 8.0, 8.0, 2);
        conflicting.modified = true;
        source.insert_node(conflicting);

        let report = editor.merge_layer(&source).unwrap();
        assert_eq!(report.updated, 0);
        assert_eq!(report.conflicts, vec![Primitive::Node(1)]);
        assert_eq!(editor.data.node(1).unwrap().lat, 9.5);
    }

    #[test]
    fn merging_a_deleted_source_deletes_an_untouched_target() {
        let mut data = DataSet::default();
        data.insert_node(versioned_node(1, 1.0, 1.0, 1));
        let mut editor = Editor::from_data(data);

        let mut source = DataSet::default();
        let mut deleted = versioned_node(1, 1.0, 1.0, 1);
        deleted.deleted = true;
        source.insert_node(deleted);

        let report = editor.merge_layer(&source).unwrap();
        assert!(report.conflicts.is_empty());
        assert!(editor.data.node(1).unwrap().deleted);
        assert!(editor.undo());
        assert!(!editor.data.node(1).unwrap().deleted);
    }

    #[test]
    fn merging_a_deleted_source_keeps_a_referenced_target_with_a_conflict() {
        let mut data = DataSet::default();
        data.insert_node(versioned_node(1, 1.0, 1.0, 1));
        let mut way = Way::new(10);
        way.nodes = vec![1];
        data.insert_way(way);
        let mut editor = Editor::from_data(data);

        let mut source = DataSet::default();
        let mut deleted = versioned_node(1, 1.0, 1.0, 1);
        deleted.deleted = true;
        source.insert_node(deleted);

        let report = editor.merge_layer(&source).unwrap();
        assert_eq!(report.conflicts, vec![Primitive::Node(1)]);
        assert!(
            !editor.data.node(1).unwrap().deleted,
            "the way still uses it"
        );
    }

    #[test]
    fn applying_an_upload_remaps_ids_and_versions() {
        use crate::api::gui::{DiffEntry, DiffResult, PrimitiveKind};
        let mut editor = Editor::default();
        let node = editor.add_node(1.0, 2.0).unwrap();
        let way = editor.add_way(&[node, node]).unwrap();
        assert!(node < 0 && way < 0);

        let result = DiffResult {
            entries: vec![
                DiffEntry {
                    kind: PrimitiveKind::Node,
                    old_id: node,
                    new_id: 100,
                    new_version: 1,
                },
                DiffEntry {
                    kind: PrimitiveKind::Way,
                    old_id: way,
                    new_id: 200,
                    new_version: 3,
                },
            ],
            errors: Vec::new(),
        };
        editor.apply_upload(&result).unwrap();
        assert!(editor.data.node(node).is_none());
        assert_eq!(editor.data.way(200).unwrap().nodes, vec![100, 100]);
        assert_eq!(editor.data.node(100).unwrap().meta.version, 1);
        assert_eq!(editor.data.way(200).unwrap().meta.version, 3);

        editor.undo();
        assert!(editor.data.node(node).is_some());
    }

    #[test]
    fn keeping_mine_adopts_the_server_version() {
        let mut editor = Editor::default();
        let node = editor.add_node(1.0, 2.0).unwrap();
        editor
            .adopt_server_version(Primitive::Node(node), 7)
            .unwrap();
        assert_eq!(editor.data.node(node).unwrap().meta.version, 7);
        editor.undo();
        assert_eq!(editor.data.node(node).unwrap().meta.version, 0);
    }

    #[test]
    fn keeping_theirs_replaces_or_removes_the_local_primitive() {
        let mut editor = Editor::default();
        let node = editor.add_node(1.0, 2.0).unwrap();
        let way = editor.add_way(&[node, node]).unwrap();
        let mut server = DataSet::default();
        let mut server_node = Node::new(node, 3.0, 4.0);
        server_node.meta.version = 5;
        server_node.tags.put("name", "server");
        server.insert_node(server_node);
        editor
            .replace_with_server(Primitive::Node(node), &server)
            .unwrap();
        assert_eq!(editor.data.node(node).unwrap().lat, 3.0);
        assert_eq!(editor.data.node(node).unwrap().meta.version, 5);
        // The way still references the node: it was replaced, not removed.
        assert_eq!(editor.data.way(way).unwrap().nodes, vec![node, node]);

        // The server deleted it: the local primitive goes away.
        editor
            .replace_with_server(Primitive::Node(node), &DataSet::default())
            .unwrap();
        assert!(editor.data.node(node).is_none());
        editor.undo();
        assert!(editor.data.node(node).is_some());
    }

    #[test]
    fn resolving_a_conflict_with_a_merged_version_is_one_undo_step() {
        let mut editor = Editor::default();
        let node = editor.add_node(1.0, 2.0).unwrap();
        editor
            .set_tag(Primitive::Node(node), "name", Some("mine"))
            .unwrap();
        editor
            .set_tag(Primitive::Node(node), "amenity", Some("bench"))
            .unwrap();
        let mut merged = DataSet::default();
        let mut resolved = Node::new(node, 3.5, 4.5);
        resolved.meta.version = 9;
        resolved.tags.put("name", "theirs");
        resolved.tags.put("amenity", "bench");
        merged.insert_node(resolved);
        let undo = editor.undo_len();
        editor
            .resolve_primitive(Primitive::Node(node), &merged)
            .unwrap();
        assert_eq!(editor.undo_len(), undo + 1);
        let node_data = editor.data.node(node).unwrap();
        assert_eq!(node_data.lat, 3.5);
        assert_eq!(node_data.meta.version, 9);
        assert_eq!(node_data.tags.get("name"), Some("theirs"));
        assert_eq!(node_data.tags.get("amenity"), Some("bench"));
        editor.undo();
        assert_eq!(
            editor.data.node(node).unwrap().tags.get("name"),
            Some("mine")
        );
    }

    #[test]
    fn resolving_a_way_conflict_brings_in_missing_nodes() {
        let mut editor = Editor::default();
        let start = editor.add_node(0.0, 0.0).unwrap();
        let way = editor.add_way(&[start]).unwrap();
        // The merged way references a node the local data does not have.
        let mut resolved = DataSet::default();
        let mut way_data = Way::new(way);
        way_data.nodes = vec![start, 99];
        way_data.meta.version = 4;
        resolved.insert_way(way_data);
        resolved.insert_node(Node::new(99, 1.0, 1.0));
        editor
            .resolve_primitive(Primitive::Way(way), &resolved)
            .unwrap();
        assert_eq!(editor.data.way(way).unwrap().nodes, vec![start, 99]);
        assert!(editor.data.node(99).is_some());
    }

    #[test]
    fn a_validator_fix_is_one_undoable_command() {
        let mut editor = Editor::default();
        let a = editor.add_node(0.0, 0.0).unwrap();
        let b = editor.add_node(0.0, 1.0).unwrap();
        let c = editor.add_node(0.0, 2.0).unwrap();
        let way = editor.add_way(&[a, b, c]).unwrap();
        let undo = editor.undo_len();
        editor
            .apply_validation_fix(&crate::validation::Fix::CloseWay(way))
            .unwrap();
        assert_eq!(editor.undo_len(), undo + 1);
        assert!(editor.data.way(way).unwrap().is_closed());
        editor.undo();
        assert!(!editor.data.way(way).unwrap().is_closed());
    }

    #[test]
    fn merging_duplicate_nodes_rewrites_their_ways() {
        let mut editor = Editor::default();
        let a = editor.add_node(0.0, 0.0).unwrap();
        let b = editor.add_node(0.0, 0.0).unwrap();
        let c = editor.add_node(0.0, 1.0).unwrap();
        let way = editor.add_way(&[a, b, c]).unwrap();
        editor
            .apply_validation_fix(&crate::validation::Fix::MergeNodes(vec![a, b]))
            .unwrap();
        assert!(editor.data.node(b).unwrap().deleted);
        assert_eq!(editor.data.way(way).unwrap().nodes, vec![a, c]);
    }

    #[test]
    fn removing_repeated_relation_members_keeps_the_first_occurrence() {
        let mut editor = Editor::default();
        let a = editor.add_node(0.0, 0.0).unwrap();
        let b = editor.add_node(0.0, 1.0).unwrap();
        let way = editor.add_way(&[a, b]).unwrap();
        let member = Member {
            kind: "way".to_string(),
            id: way,
            role: "outer".to_string(),
        };
        let relation = editor
            .add_relation(&[member.clone(), member], &crate::model::Tags::new())
            .unwrap();
        let undo = editor.undo_len();
        editor
            .apply_validation_fix(&crate::validation::Fix::RemoveRepeatedRelationMembers {
                relation,
                members: vec![crate::validation::Primitive::Way(way)],
            })
            .unwrap();
        assert_eq!(editor.undo_len(), undo + 1);
        assert_eq!(editor.data.relation(relation).unwrap().members.len(), 1);
        assert!(editor.undo());
        assert_eq!(editor.data.relation(relation).unwrap().members.len(), 2);
    }

    #[test]
    fn removing_a_duplicated_way_node_keeps_the_first_occurrence() {
        let mut editor = Editor::default();
        let a = editor.add_node(0.0, 0.0).unwrap();
        let b = editor.add_node(0.0, 1.0).unwrap();
        let way = editor.add_way(&[a, b, b]).unwrap();
        editor
            .apply_validation_fix(&crate::validation::Fix::RemoveWayNode { way, node: b })
            .unwrap();
        assert_eq!(editor.data.way(way).unwrap().nodes, vec![a, b]);
    }

    #[test]
    fn mapcss_tag_fixes_apply_and_undo() {
        use crate::validation::{Fix, Primitive as VPrim};
        let mut editor = Editor::default();
        let node = editor.add_node(0.0, 0.0).unwrap();
        let primitive = VPrim::Node(node);
        let undo = editor.undo_len();
        editor
            .apply_validation_fix(&Fix::AddTag {
                primitive,
                key: "barrier".to_owned(),
                value: "fence".to_owned(),
            })
            .unwrap();
        assert_eq!(editor.undo_len(), undo + 1);
        assert_eq!(
            editor.data.node(node).unwrap().tags.get("barrier"),
            Some("fence")
        );
        editor
            .apply_validation_fix(&Fix::ChangeKey {
                primitive,
                old_key: "barrier".to_owned(),
                new_key: "fence".to_owned(),
            })
            .unwrap();
        let tags = &editor.data.node(node).unwrap().tags;
        assert_eq!(tags.get("barrier"), None);
        assert_eq!(tags.get("fence"), Some("fence"));
        editor
            .apply_validation_fix(&Fix::RemoveTag {
                primitive,
                key: "fence".to_owned(),
            })
            .unwrap();
        assert!(editor.data.node(node).unwrap().tags.is_empty());
        editor.undo();
        assert_eq!(
            editor.data.node(node).unwrap().tags.get("fence"),
            Some("fence")
        );
    }

    #[test]
    fn purge_removes_deleted_primitives_as_one_undo_step() {
        let mut editor = Editor::from_data(crate::xml::parse_str(
            "<osm version='0.6'>\
               <node id='1' lat='1' lon='1'/>\
               <node id='2' lat='2' lon='2'/>\
               <way id='10'><nd ref='1'/><nd ref='2'/></way>\
             </osm>",
        ));
        editor.delete(Primitive::Way(10)).unwrap();
        assert!(editor.data.way(10).unwrap().deleted);
        let removed = editor.purge().unwrap();
        assert_eq!(removed, 1);
        assert!(editor.data.way(10).is_none());
        assert_eq!(editor.undo_label(), Some("Purge"));
        editor.undo();
        assert!(editor.data.way(10).is_some_and(|way| way.deleted));
        assert_eq!(editor.purge().unwrap(), 1);
        assert_eq!(editor.purge().unwrap(), 0);
    }

    #[test]
    fn detaching_keeps_the_primitive_and_removes_its_memberships() {
        let mut editor = Editor::from_data(crate::xml::parse_str(
            "<osm version='0.6'>\
               <node id='1' lat='1' lon='1'/>\
               <node id='2' lat='2' lon='2'/>\
               <node id='3' lat='3' lon='3'/>\
               <way id='10'><nd ref='1'/><nd ref='2'/></way>\
               <relation id='20'><member type='way' ref='10' role='outer'/>\
                 <member type='node' ref='3' role=''/></relation>\
             </osm>",
        ));
        let removed = editor
            .detach_from_relations(&[Primitive::Way(10)])
            .unwrap();
        assert_eq!(removed, 1);
        assert!(!editor.data.way(10).unwrap().deleted);
        let relation = editor.data.relation(20).unwrap();
        assert_eq!(relation.members.len(), 1);
        assert_eq!(relation.members[0].id, 3);
        editor.undo();
        assert_eq!(editor.data.relation(20).unwrap().members.len(), 2);
    }

    fn plugin_tags(entries: &[(&str, &str)]) -> Tags {
        let mut tags = Tags::new();
        for (key, value) in entries {
            tags.put(*key, *value);
        }
        tags
    }

    #[test]
    fn map_mode_ops_are_one_undo_step_with_tags_and_closed_geometry() {
        let mut editor = Editor::from_data(DataSet::default());
        let before_undo = editor.undo_len();
        let ops = vec![
            MapModeOp::AddNode {
                lat: 52.0,
                lon: 13.0,
                tags: plugin_tags(&[("amenity", "bench")]),
                as_ref: None,
            },
            MapModeOp::AddWay {
                // [a, b, a]: the repeated coordinate is one node, so the way
                // is really closed instead of merely ending at the same place.
                nodes: vec![
                    MapModeWayNode::New {
                        lat: 52.5,
                        lon: 13.4,
                    },
                    MapModeWayNode::New {
                        lat: 52.51,
                        lon: 13.41,
                    },
                    MapModeWayNode::New {
                        lat: 52.5,
                        lon: 13.4,
                    },
                ],
                tags: plugin_tags(&[("building", "yes"), ("name", "WAT shed")]),
                select: true,
                as_ref: None,
            },
        ];
        let report = editor.apply_map_mode_ops(&ops).unwrap();
        assert_eq!(editor.undo_len(), before_undo + 1, "exactly one undo step");
        assert_eq!(report.nodes_added.len(), 3);
        assert_eq!(report.ways_added.len(), 1);
        assert_eq!(
            report.selection,
            vec![MapModeSelectionOp::Select(Primitive::Way(
                report.ways_added[0]
            ))]
        );
        let way = editor.data.way(report.ways_added[0]).unwrap();
        assert_eq!(way.tags.get("building"), Some("yes"));
        assert_eq!(way.tags.get("name"), Some("WAT shed"));
        assert_eq!(way.nodes.len(), 3);
        assert_eq!(way.nodes[0], way.nodes[2], "the ring is closed");
        let first = editor.data.node(way.nodes[0]).unwrap();
        let second = editor.data.node(way.nodes[1]).unwrap();
        assert_eq!((first.lat, first.lon), (52.5, 13.4));
        assert_eq!((second.lat, second.lon), (52.51, 13.41));
        assert!(first.modified && second.modified);

        assert!(editor.undo());
        assert!(
            editor.data.ways.is_empty() && editor.data.nodes.is_empty(),
            "undo removes the way and its new nodes"
        );
    }

    #[test]
    fn a_bad_map_mode_op_rolls_back_the_whole_event() {
        let mut editor = three_node_way();
        let node = editor.data.node_ids().next().unwrap();
        let undo_len = editor.undo_len();
        let revision = editor.revision();
        let ops = vec![
            MapModeOp::AddNode {
                lat: 1.0,
                lon: 2.0,
                tags: Tags::new(),
                as_ref: None,
            },
            MapModeOp::SetTags {
                primitive: Primitive::Node(node),
                tags: plugin_tags(&[("name", "changed")]),
            },
            // The last op fails: the way does not exist.
            MapModeOp::SetTags {
                primitive: Primitive::Way(999),
                tags: plugin_tags(&[("name", "missing")]),
            },
        ];
        assert!(editor.apply_map_mode_ops(&ops).is_err());
        assert_eq!(editor.undo_len(), undo_len, "no undo entry for a failed event");
        assert_eq!(editor.revision(), revision);
        assert_eq!(editor.data.nodes.len(), 3, "the added node was rolled back");
        assert_eq!(editor.data.node(node).unwrap().tags.get("name"), None);
    }

    #[test]
    fn selection_and_message_ops_add_no_undo_step() {
        let mut editor = three_node_way();
        let node = editor.data.node_ids().next().unwrap();
        let undo_len = editor.undo_len();
        let report = editor
            .apply_map_mode_ops(&[
                MapModeOp::Select {
                    primitive: Primitive::Node(node),
                },
                MapModeOp::ClearSelection,
                MapModeOp::Message {
                    text: "hello".to_owned(),
                },
            ])
            .unwrap();
        assert_eq!(editor.undo_len(), undo_len);
        assert_eq!(
            report.selection,
            vec![
                MapModeSelectionOp::Select(Primitive::Node(node)),
                MapModeSelectionOp::Clear
            ]
        );
        assert_eq!(report.messages, vec!["hello".to_owned()]);
    }

    #[test]
    fn map_mode_op_limits_and_bad_values_are_refused() {
        let mut editor = Editor::from_data(DataSet::default());
        let too_many: Vec<MapModeOp> = (0..=crate::plugin::MAX_MAP_MODE_OPS)
            .map(|_| MapModeOp::ClearSelection)
            .collect();
        assert!(editor.apply_map_mode_ops(&too_many).is_err());

        let bad_coordinate = [MapModeOp::AddNode {
            lat: 91.0,
            lon: 0.0,
            tags: Tags::new(),
            as_ref: None,
        }];
        assert!(editor.apply_map_mode_ops(&bad_coordinate).is_err());

        let long_tag = [MapModeOp::AddNode {
            lat: 1.0,
            lon: 2.0,
            tags: plugin_tags(&[("k", &"x".repeat(256))]),
            as_ref: None,
        }];
        assert!(editor.apply_map_mode_ops(&long_tag).is_err());

        let missing_node = [MapModeOp::AddWay {
            nodes: vec![MapModeWayNode::Id(404)],
            tags: Tags::new(),
            select: false,
            as_ref: None,
        }];
        assert!(editor.apply_map_mode_ops(&missing_node).is_err());
        assert!(editor.data.nodes.is_empty() && editor.data.ways.is_empty());
        assert_eq!(editor.undo_len(), 0);
    }

    #[test]
    fn insert_node_changes_the_way_and_a_ref_reuses_that_node_in_one_undo_step() {
        let mut editor = three_node_way();
        let way = editor.data.way_ids().next().unwrap();
        let undo_len = editor.undo_len();
        let report = editor
            .apply_map_mode_ops(&[
                MapModeOp::InsertNode {
                    way,
                    lat: 0.0,
                    lon: 1.5,
                    as_ref: Some("p1".to_owned()),
                },
                MapModeOp::AddWay {
                    nodes: vec![
                        MapModeWayNode::Ref("p1".to_owned()),
                        MapModeWayNode::New {
                            lat: 0.1,
                            lon: 1.6,
                        },
                        MapModeWayNode::Ref("p1".to_owned()),
                    ],
                    tags: plugin_tags(&[("building", "yes")]),
                    select: true,
                    as_ref: None,
                },
            ])
            .unwrap();
        assert_eq!(editor.undo_len(), undo_len + 1, "one undo step");

        let nodes = editor.data.way(way).unwrap().nodes.clone();
        assert_eq!(nodes.len(), 4, "the node joined the way");
        let inserted = report.nodes_added[0];
        assert_eq!(nodes[2], inserted);
        let node = editor.data.node(inserted).unwrap();
        assert!((node.lon - 1.5).abs() < 1e-12, "snapped onto the segment");
        assert!(node.modified);

        let added = report.ways_added[0];
        let ring = editor.data.way(added).unwrap().nodes.clone();
        assert_eq!(ring[0], inserted, "the ref resolved to the inserted node");
        assert_eq!(ring[2], inserted);
        assert_eq!(report.ways_changed, vec![way]);
        assert_eq!(
            report.selection,
            vec![MapModeSelectionOp::Select(Primitive::Way(added))]
        );

        // One undo removes the building and the inserted node together.
        assert!(editor.undo());
        assert_eq!(editor.data.way(way).unwrap().nodes.len(), 3);
        assert!(editor.data.node(inserted).is_none());
        assert!(editor.data.way(added).is_none());
    }

    #[test]
    fn insert_node_refusals_leave_no_partial_edit() {
        let mut editor = three_node_way();
        let way = editor.data.way_ids().next().unwrap();
        let undo_len = editor.undo_len();
        let revision = editor.revision();
        let first = MapModeOp::AddNode {
            lat: 1.0,
            lon: 2.0,
            tags: Tags::new(),
            as_ref: None,
        };

        // An unknown ref in a later op rolls the earlier node back.
        assert!(
            editor
                .apply_map_mode_ops(&[
                    first.clone(),
                    MapModeOp::AddWay {
                        nodes: vec![MapModeWayNode::Ref("missing".to_owned())],
                        tags: Tags::new(),
                        select: false,
                        as_ref: None,
                    },
                ])
                .is_err()
        );
        assert_eq!(editor.data.nodes.len(), 3);
        assert_eq!(editor.undo_len(), undo_len);
        assert_eq!(editor.revision(), revision);

        // Far from the way: over the insert tolerance.
        assert!(
            editor
                .apply_map_mode_ops(&[MapModeOp::InsertNode {
                    way,
                    lat: 0.001,
                    lon: 1.5,
                    as_ref: None,
                }])
                .is_err()
        );
        // A missing way.
        assert!(
            editor
                .apply_map_mode_ops(&[MapModeOp::InsertNode {
                    way: 999,
                    lat: 0.0,
                    lon: 1.5,
                    as_ref: None,
                }])
                .is_err()
        );
        // The same ref declared twice.
        assert!(
            editor
                .apply_map_mode_ops(&[
                    MapModeOp::InsertNode {
                        way,
                        lat: 0.0,
                        lon: 0.5,
                        as_ref: Some("p1".to_owned()),
                    },
                    MapModeOp::InsertNode {
                        way,
                        lat: 0.0,
                        lon: 1.5,
                        as_ref: Some("p1".to_owned()),
                    },
                ])
                .is_err()
        );
        // An empty ref name.
        assert!(
            editor
                .apply_map_mode_ops(&[MapModeOp::InsertNode {
                    way,
                    lat: 0.0,
                    lon: 0.5,
                    as_ref: Some(String::new()),
                }])
                .is_err()
        );
        assert_eq!(editor.data.nodes.len(), 3);
        assert_eq!(editor.data.way(way).unwrap().nodes.len(), 3);
        assert_eq!(editor.undo_len(), undo_len);
    }

    #[test]
    fn add_node_and_add_way_refs_reach_later_ops_of_the_same_event() {
        let mut editor = Editor::from_data(DataSet::default());
        let relation = editor.add_relation(&[], &Tags::new()).unwrap();
        let undo_len = editor.undo_len();
        let report = editor
            .apply_map_mode_ops(&[
                MapModeOp::AddNode {
                    lat: 1.0,
                    lon: 2.0,
                    tags: Tags::new(),
                    as_ref: Some("n1".to_owned()),
                },
                MapModeOp::AddWay {
                    nodes: vec![
                        MapModeWayNode::Ref("n1".to_owned()),
                        MapModeWayNode::New {
                            lat: 1.1,
                            lon: 2.1,
                        },
                        MapModeWayNode::Ref("n1".to_owned()),
                    ],
                    tags: Tags::new(),
                    select: false,
                    as_ref: Some("b1".to_owned()),
                },
                MapModeOp::AddMember {
                    relation,
                    kind: "way".to_owned(),
                    id: MapModeId::Ref("b1".to_owned()),
                    role: "outer".to_owned(),
                },
                MapModeOp::AddMember {
                    relation,
                    kind: "node".to_owned(),
                    id: MapModeId::Ref("n1".to_owned()),
                    role: "label".to_owned(),
                },
            ])
            .unwrap();
        assert_eq!(editor.undo_len(), undo_len + 1, "one undo step");
        let node = report.nodes_added[0];
        let way = report.ways_added[0];
        let nodes = editor.data.way(way).unwrap().nodes.clone();
        assert_eq!(nodes, vec![node, nodes[1], node], "the ref is the new node");
        let members = &editor.data.relation(relation).unwrap().members;
        assert_eq!(members.len(), 2);
        assert_eq!((members[0].kind.as_str(), members[0].id), ("way", way));
        assert_eq!(members[0].role, "outer");
        assert_eq!((members[1].kind.as_str(), members[1].id), ("node", node));
        assert_eq!(members[1].role, "label");

        // Undo takes the way, its nodes and both memberships back together.
        assert!(editor.undo());
        assert!(editor.data.ways.is_empty());
        assert!(editor.data.nodes.is_empty());
        assert!(editor.data.relation(relation).unwrap().members.is_empty());
    }

    #[test]
    fn member_and_delete_ops_are_one_undo_step() {
        let mut editor = three_node_way();
        let way = editor.data.way_ids().next().unwrap();
        let node = editor.add_node(0.5, 0.5).unwrap();
        let relation = editor
            .add_relation(
                &[Member {
                    kind: "node".to_owned(),
                    id: node,
                    role: "label".to_owned(),
                }],
                &Tags::new(),
            )
            .unwrap();
        let undo_len = editor.undo_len();
        let report = editor
            .apply_map_mode_ops(&[
                MapModeOp::AddMember {
                    relation,
                    kind: "way".to_owned(),
                    id: MapModeId::Id(way),
                    role: "outer".to_owned(),
                },
                MapModeOp::RemoveMember {
                    relation,
                    kind: "node".to_owned(),
                    id: MapModeId::Id(node),
                    role: "label".to_owned(),
                },
                MapModeOp::Delete {
                    kind: "node".to_owned(),
                    id: MapModeId::Id(node),
                },
            ])
            .unwrap();
        assert_eq!(editor.undo_len(), undo_len + 1, "one undo step");
        assert_eq!(report.members_changed, vec![relation, relation]);
        assert_eq!(report.deleted, vec![Primitive::Node(node)]);
        let members = &editor.data.relation(relation).unwrap().members;
        assert_eq!(members.len(), 1);
        assert_eq!((members[0].kind.as_str(), members[0].id), ("way", way));
        assert!(editor.data.node(node).unwrap().deleted);

        // One undo restores the node and the original membership.
        assert!(editor.undo());
        assert!(!editor.data.node(node).unwrap().deleted);
        let members = &editor.data.relation(relation).unwrap().members;
        assert_eq!(members.len(), 1);
        assert_eq!((members[0].kind.as_str(), members[0].id), ("node", node));
        assert_eq!(members[0].role, "label");
    }

    #[test]
    fn a_delete_is_allowed_when_the_same_event_handles_the_reference() {
        // The node is a member of the relation and part of the way: deleting
        // all three in one event is consistent, deleting only the node is not.
        let mut editor = three_node_way();
        let way = editor.data.way_ids().next().unwrap();
        let node = editor.data.way(way).unwrap().nodes[0];
        let relation = editor
            .add_relation(
                &[Member {
                    kind: "node".to_owned(),
                    id: node,
                    role: "label".to_owned(),
                }],
                &Tags::new(),
            )
            .unwrap();
        let undo_len = editor.undo_len();

        assert!(
            editor
                .apply_map_mode_ops(&[MapModeOp::Delete {
                    kind: "node".to_owned(),
                    id: MapModeId::Id(node),
                }])
                .is_err(),
            "a referenced node is refused"
        );
        assert_eq!(editor.undo_len(), undo_len);
        assert!(!editor.data.node(node).unwrap().deleted);

        // Removing the relation membership and deleting the way first makes
        // the node deletable in the same op list.
        let report = editor
            .apply_map_mode_ops(&[
                MapModeOp::RemoveMember {
                    relation,
                    kind: "node".to_owned(),
                    id: MapModeId::Id(node),
                    role: "label".to_owned(),
                },
                MapModeOp::Delete {
                    kind: "way".to_owned(),
                    id: MapModeId::Id(way),
                },
                MapModeOp::Delete {
                    kind: "node".to_owned(),
                    id: MapModeId::Id(node),
                },
            ])
            .unwrap();
        assert_eq!(report.deleted.len(), 2);
        assert_eq!(editor.undo_len(), undo_len + 1);
        assert!(editor.undo());
        assert!(!editor.data.node(node).unwrap().deleted);
        assert!(!editor.data.way(way).unwrap().deleted);
        assert_eq!(editor.data.relation(relation).unwrap().members.len(), 1);
    }

    #[test]
    fn membership_and_delete_refusals_leave_no_partial_edit() {
        let mut editor = three_node_way();
        let way = editor.data.way_ids().next().unwrap();
        let node = editor.data.way(way).unwrap().nodes[0];
        let relation = editor
            .add_relation(
                &[Member {
                    kind: "way".to_owned(),
                    id: way,
                    role: "outer".to_owned(),
                }],
                &Tags::new(),
            )
            .unwrap();
        let undo_len = editor.undo_len();

        // A duplicate member with the same role.
        assert!(
            editor
                .apply_map_mode_ops(&[MapModeOp::AddMember {
                    relation,
                    kind: "way".to_owned(),
                    id: MapModeId::Id(way),
                    role: "outer".to_owned(),
                }])
                .is_err()
        );
        // The same member with a different role is a different membership.
        assert!(
            editor
                .apply_map_mode_ops(&[MapModeOp::AddMember {
                    relation,
                    kind: "way".to_owned(),
                    id: MapModeId::Id(way),
                    role: "label".to_owned(),
                }])
                .is_ok()
        );
        editor.undo();
        // Removing a membership that is not there.
        assert!(
            editor
                .apply_map_mode_ops(&[MapModeOp::RemoveMember {
                    relation,
                    kind: "way".to_owned(),
                    id: MapModeId::Id(way),
                    role: "missing".to_owned(),
                }])
                .is_err()
        );
        // A missing relation, and a deleted one.
        assert!(
            editor
                .apply_map_mode_ops(&[MapModeOp::AddMember {
                    relation: 999,
                    kind: "way".to_owned(),
                    id: MapModeId::Id(way),
                    role: String::new(),
                }])
                .is_err()
        );
        let deleted = editor
            .add_relation(
                &[Member {
                    kind: "way".to_owned(),
                    id: way,
                    role: String::new(),
                }],
                &Tags::new(),
            )
            .unwrap();
        editor.delete(Primitive::Relation(deleted)).unwrap();
        assert!(
            editor
                .apply_map_mode_ops(&[MapModeOp::AddMember {
                    relation: deleted,
                    kind: "way".to_owned(),
                    id: MapModeId::Id(way),
                    role: String::new(),
                }])
                .is_err()
        );
        // A ref of the wrong type, and an unknown ref.
        assert!(
            editor
                .apply_map_mode_ops(&[
                    MapModeOp::AddNode {
                        lat: 1.0,
                        lon: 2.0,
                        tags: Tags::new(),
                        as_ref: Some("n1".to_owned()),
                    },
                    MapModeOp::AddMember {
                        relation,
                        kind: "way".to_owned(),
                        id: MapModeId::Ref("n1".to_owned()),
                        role: String::new(),
                    },
                ])
                .is_err()
        );
        assert!(
            editor
                .apply_map_mode_ops(&[MapModeOp::Delete {
                    kind: "node".to_owned(),
                    id: MapModeId::Ref("missing".to_owned()),
                }])
                .is_err()
        );
        // A role over the limit.
        assert!(
            editor
                .apply_map_mode_ops(&[MapModeOp::AddMember {
                    relation,
                    kind: "way".to_owned(),
                    id: MapModeId::Id(way),
                    role: "x".repeat(crate::plugin::MAX_MAP_MODE_ROLE_BYTES + 1),
                }])
                .is_err()
        );
        assert_eq!(editor.data.nodes.len(), 3);
        assert_eq!(editor.data.ways.len(), 1);
        // Undo the two setup edits (the extra relation and its delete) so the
        // history is back where it started.
        assert!(editor.undo());
        assert!(editor.undo());
        assert_eq!(editor.undo_len(), undo_len);
    }

    #[test]
    fn too_many_membership_ops_and_refs_are_refused() {
        let mut editor = three_node_way();
        let way = editor.data.way_ids().next().unwrap();
        let relation = editor
            .add_relation(
                &[Member {
                    kind: "way".to_owned(),
                    id: way,
                    role: String::new(),
                }],
                &Tags::new(),
            )
            .unwrap();
        let undo_len = editor.undo_len();
        let too_many: Vec<MapModeOp> = (0..=crate::plugin::MAX_MAP_MODE_MEMBERSHIP_OPS)
            .map(|_| MapModeOp::Delete {
                kind: "way".to_owned(),
                id: MapModeId::Id(way),
            })
            .collect();
        assert!(editor.apply_map_mode_ops(&too_many).is_err());

        // 32 refs fit, the 33rd is refused.
        let mut ops = Vec::new();
        for index in 0..=crate::plugin::MAX_MAP_MODE_REFS {
            ops.push(MapModeOp::AddNode {
                lat: 1.0 + index as f64,
                lon: 2.0,
                tags: Tags::new(),
                as_ref: Some(format!("n{index}")),
            });
        }
        assert!(editor.apply_map_mode_ops(&ops).is_err());
        assert_eq!(editor.undo_len(), undo_len);
        assert_eq!(editor.data.nodes.len(), 3);
        assert_eq!(editor.data.relation(relation).unwrap().members.len(), 1);
    }

    #[test]
    fn a_huge_segment_index_is_refused_without_overflow() {
        let mut editor = three_node_way();
        let way = editor.data.way_ids().next().unwrap();
        let node = editor.data.way(way).unwrap().nodes[0];
        let undo_len = editor.undo_len();
        assert!(editor.insert_node_into_way(way, usize::MAX, node).is_err());
        assert!(editor.add_node_into_way(way, usize::MAX, 1.0, 2.0).is_err());
        assert_eq!(editor.undo_len(), undo_len);
        assert_eq!(editor.data.way(way).unwrap().nodes.len(), 3);
    }

    #[test]
    fn add_way_refuses_a_deleted_node_and_leaves_no_partial_edit() {
        let mut editor = three_node_way();
        let way = editor.data.way_ids().next().unwrap();
        let node = editor.data.way(way).unwrap().nodes[1];
        editor.delete(Primitive::Node(node)).unwrap();
        assert!(editor.data.node(node).unwrap().deleted);
        let undo_len = editor.undo_len();
        let revision = editor.revision();
        let ops = [
            MapModeOp::AddNode {
                lat: 1.0,
                lon: 2.0,
                tags: Tags::new(),
                as_ref: None,
            },
            MapModeOp::AddWay {
                nodes: vec![MapModeWayNode::Id(node)],
                tags: Tags::new(),
                select: false,
                as_ref: None,
            },
        ];
        assert!(editor.apply_map_mode_ops(&ops).is_err());
        assert_eq!(editor.undo_len(), undo_len);
        assert_eq!(editor.revision(), revision);
        assert_eq!(editor.data.nodes.len(), 3);
        assert_eq!(editor.data.ways.len(), 1);
    }

    #[test]
    fn the_cached_parent_relation_index_never_returns_a_stale_parent() {
        use crate::relation_index::ParentRelation;

        let mut editor = three_node_way();
        let way = editor.data.way_ids().next().unwrap();
        let node = editor.data.way(way).unwrap().nodes[0];
        let relation = editor
            .add_relation(
                &[Member {
                    kind: "way".to_owned(),
                    id: way,
                    role: "outer".to_owned(),
                }],
                &Tags::new(),
            )
            .unwrap();
        let parent = |editor: &Editor, primitive| editor.parents_of(primitive);
        assert_eq!(
            parent(&editor, Primitive::Way(way)),
            vec![ParentRelation {
                relation,
                role: "outer".to_owned()
            }]
        );

        // A plugin membership op is visible at once.
        editor
            .apply_map_mode_ops(&[MapModeOp::AddMember {
                relation,
                kind: "node".to_owned(),
                id: MapModeId::Id(node),
                role: "label".to_owned(),
            }])
            .unwrap();
        assert_eq!(
            parent(&editor, Primitive::Node(node)),
            vec![ParentRelation {
                relation,
                role: "label".to_owned()
            }]
        );

        // Undo drops it, redo brings it back.
        assert!(editor.undo());
        assert!(parent(&editor, Primitive::Node(node)).is_empty());
        assert!(editor.redo());
        assert_eq!(parent(&editor, Primitive::Node(node)).len(), 1);

        // Deleting the relation drops every membership; undo restores them.
        editor.delete(Primitive::Relation(relation)).unwrap();
        assert!(parent(&editor, Primitive::Way(way)).is_empty());
        assert!(parent(&editor, Primitive::Node(node)).is_empty());
        assert!(editor.undo());
        assert_eq!(parent(&editor, Primitive::Way(way)).len(), 1);
        assert_eq!(parent(&editor, Primitive::Node(node)).len(), 1);

        // A download merge adds a new relation containing the way.
        let mut download = DataSet::default();
        let mut downloaded = Relation::new(99);
        downloaded.members.push(Member {
            kind: "way".to_owned(),
            id: way,
            role: "inner".to_owned(),
        });
        download.insert_relation(downloaded);
        editor.merge_download(&download).unwrap();
        assert!(
            parent(&editor, Primitive::Way(way))
                .iter()
                .any(|entry| entry.relation == 99)
        );

        // A layer merge adds one for the node, and undo removes it again.
        let mut source = DataSet::default();
        let mut merged = Relation::new(100);
        merged.members.push(Member {
            kind: "node".to_owned(),
            id: node,
            role: "stop".to_owned(),
        });
        source.insert_relation(merged);
        editor.merge_layer(&source).unwrap();
        assert!(
            parent(&editor, Primitive::Node(node))
                .iter()
                .any(|entry| entry.relation == 100)
        );
        assert!(editor.undo());
        assert!(
            !parent(&editor, Primitive::Node(node))
                .iter()
                .any(|entry| entry.relation == 100)
        );
    }

    #[test]
    fn map_mode_refs_are_checked_in_order_and_never_half_applied() {
        let mut editor = three_node_way();
        let undo_len = editor.undo_len();

        // A ref used before it is declared.
        assert!(
            editor
                .apply_map_mode_ops(&[MapModeOp::AddWay {
                    nodes: vec![MapModeWayNode::Ref("early".to_owned())],
                    tags: Tags::new(),
                    select: false,
                    as_ref: None,
                }])
                .is_err()
        );
        // The same name declared twice, through two different ops.
        assert!(
            editor
                .apply_map_mode_ops(&[
                    MapModeOp::AddNode {
                        lat: 1.0,
                        lon: 2.0,
                        tags: Tags::new(),
                        as_ref: Some("twice".to_owned()),
                    },
                    MapModeOp::AddNode {
                        lat: 3.0,
                        lon: 4.0,
                        tags: Tags::new(),
                        as_ref: Some("twice".to_owned()),
                    },
                ])
                .is_err()
        );
        // A ref that is never used is harmless.
        let report = editor
            .apply_map_mode_ops(&[MapModeOp::AddNode {
                lat: 5.0,
                lon: 6.0,
                tags: Tags::new(),
                as_ref: Some("unused".to_owned()),
            }])
            .unwrap();
        assert_eq!(report.nodes_added.len(), 1);
        editor.undo();
        assert_eq!(editor.undo_len(), undo_len);
        assert_eq!(editor.data.nodes.len(), 3, "no partial primitive");
    }

    #[test]
    fn a_map_mode_add_way_cannot_reuse_a_node_deleted_earlier_in_the_event() {
        let mut editor = three_node_way();
        let way = editor.data.way_ids().next().unwrap();
        let node = editor.data.way(way).unwrap().nodes[0];
        let undo_len = editor.undo_len();
        let ops = [
            MapModeOp::Delete {
                kind: "node".to_owned(),
                id: MapModeId::Id(node),
            },
            MapModeOp::AddWay {
                nodes: vec![MapModeWayNode::Id(node)],
                tags: Tags::new(),
                select: false,
                as_ref: None,
            },
        ];
        // The node is still in the way, so even the delete alone is refused;
        // if it were deletable, the new way would have to be refused too.
        assert!(editor.apply_map_mode_ops(&ops).is_err());
        assert_eq!(editor.undo_len(), undo_len);
        assert!(!editor.data.node(node).unwrap().deleted);
        assert_eq!(editor.data.ways.len(), 1);
    }

    #[test]
    fn deleting_a_primitive_created_in_the_same_event_is_one_undoable_tombstone() {
        let mut editor = three_node_way();
        let undo_len = editor.undo_len();
        let report = editor
            .apply_map_mode_ops(&[
                MapModeOp::AddNode {
                    lat: 1.0,
                    lon: 2.0,
                    tags: Tags::new(),
                    as_ref: Some("n1".to_owned()),
                },
                MapModeOp::Delete {
                    kind: "node".to_owned(),
                    id: MapModeId::Ref("n1".to_owned()),
                },
            ])
            .unwrap();
        let created = report.nodes_added[0];
        assert_eq!(report.deleted, vec![Primitive::Node(created)]);
        assert!(editor.data.node(created).unwrap().deleted);
        assert_eq!(editor.undo_len(), undo_len + 1);
        // Undo reverts the whole event: the node did not exist before it.
        assert!(editor.undo());
        assert!(editor.data.node(created).is_none());
        assert!(editor.redo());
        assert!(editor.data.node(created).unwrap().deleted);
    }

    #[test]
    fn an_event_with_only_selection_or_messages_adds_no_undo_entry() {
        let mut editor = three_node_way();
        let undo_len = editor.undo_len();
        let revision = editor.revision();
        let report = editor
            .apply_map_mode_ops(&[
                MapModeOp::Select {
                    primitive: Primitive::Node(999),
                },
                MapModeOp::ClearSelection,
                MapModeOp::Message {
                    text: "nothing to do".to_owned(),
                },
            ])
            .unwrap();
        assert_eq!(report.selection.len(), 2);
        assert_eq!(report.messages, vec!["nothing to do".to_owned()]);
        assert_eq!(editor.undo_len(), undo_len);
        assert_eq!(editor.revision(), revision);
        // An empty op list is the same no-op.
        let report = editor.apply_map_mode_ops(&[]).unwrap();
        assert!(report.selection.is_empty() && report.messages.is_empty());
        assert_eq!(editor.undo_len(), undo_len);
    }
}
