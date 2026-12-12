//! The merge model behind upload conflict resolution.
//!
//! Each conflicted primitive keeps three versions: **mine** (the local data set
//! at the time the conflict opened), **theirs** (the server's answer to a fresh
//! GET) and the **merged** result. The defaults follow JOSM's conflict dialog
//! rules: a tag both sides set differently keeps my value (my change wins), a
//! tag only the server has is taken over (I never touched it), way nodes and
//! relation members are merged as sequences, and a primitive the server deleted
//! while I modified it is a delete-vs-modify conflict.
//!
//! `ConflictItem` holds the three versions and the user's per-field choices;
//! [`ConflictItem::merged_data`] builds the primitive a resolution writes back.

use rosm_core::model::{DataSet, Member, Tags};

use crate::osm::PrimitiveRef;

/// What the user chose for one conflicting primitive (or one of its fields).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConflictChoice {
    KeepMine,
    KeepTheirs,
    /// Take the automatically merged version (JOSM's merge rules).
    UseMerged,
}

impl ConflictChoice {
    pub fn label(self) -> &'static str {
        match self {
            Self::KeepMine => "Keep mine",
            Self::KeepTheirs => "Keep theirs",
            Self::UseMerged => "Use merged",
        }
    }
}

/// The shape of one upload conflict, which decides the merge rules.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConflictKind {
    /// Both sides still have the primitive and the server has a newer version.
    ModifyModify,
    /// The server deleted the primitive while I modified it (delete-vs-modify).
    ServerDeleted,
    /// I deleted the primitive while the server modified it.
    LocalDeleted,
}

impl ConflictKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::ModifyModify => "modified on both sides",
            Self::ServerDeleted => "deleted on the server, modified by me",
            Self::LocalDeleted => "deleted by me, modified on the server",
        }
    }

    /// The short case name used by "apply to all identical cases".
    pub fn case(self) -> &'static str {
        match self {
            Self::ModifyModify => "modify/modify",
            Self::ServerDeleted => "server delete/modify",
            Self::LocalDeleted => "local delete/modify",
        }
    }
}

/// How one tag differs between the two versions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TagDiff {
    /// Both versions have the same value.
    Same,
    /// Only my version has the tag.
    MineOnly,
    /// Only the server version has the tag.
    TheirOnly,
    /// Both have it with different values.
    Changed,
}

impl TagDiff {
    pub fn label(self) -> &'static str {
        match self {
            Self::Same => "same",
            Self::MineOnly => "mine only",
            Self::TheirOnly => "server only",
            Self::Changed => "changed",
        }
    }
}

/// One tag row of a conflict: the key, both values and how they differ.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConflictTagRow {
    pub key: String,
    pub mine: Option<String>,
    pub theirs: Option<String>,
    pub diff: TagDiff,
}

impl ConflictTagRow {
    fn of(key: &str, mine: Option<&str>, theirs: Option<&str>) -> Self {
        let diff = match (mine, theirs) {
            (Some(m), Some(t)) if m == t => TagDiff::Same,
            (Some(_), Some(_)) => TagDiff::Changed,
            (Some(_), None) => TagDiff::MineOnly,
            (None, Some(_)) => TagDiff::TheirOnly,
            (None, None) => TagDiff::Same,
        };
        Self {
            key: key.to_owned(),
            mine: mine.map(str::to_owned),
            theirs: theirs.map(str::to_owned),
            diff,
        }
    }

    /// Whether the row needs a decision (the two sides disagree).
    pub fn needs_decision(&self) -> bool {
        self.diff != TagDiff::Same
    }
}

/// One primitive the server disagreed about, with its three versions.
#[derive(Clone, Debug)]
pub struct ConflictItem {
    pub primitive: PrimitiveRef,
    /// The server's version of the primitive, when it still exists there.
    pub server: Option<DataSet>,
    /// The version the server has (or had, when it is deleted).
    pub server_version: u32,
    /// The local version that was uploaded.
    pub my_version: u32,
    /// What kind of disagreement this is.
    pub kind: ConflictKind,
    /// My live version at the time the conflict was opened.
    pub mine: Option<DataSet>,
    /// The default merged version; `None` when the merge result is a deletion.
    pub merged: Option<DataSet>,
    /// The server response could not be fetched; only my side is known.
    pub server_unknown: bool,
    /// The default for every field: mine, theirs or the merged version.
    pub choice: Option<ConflictChoice>,
    /// Per-tag overrides: the tag key maps to `true` when the server's value
    /// wins. Keys absent here follow [`ConflictItem::choice`].
    pub tag_theirs: std::collections::BTreeMap<String, bool>,
    /// Geometry override (position, node list or member list): `true` takes
    /// the server's.
    pub geometry_theirs: Option<bool>,
    /// Per-member overrides for relations, keyed by member index.
    pub member_theirs: std::collections::BTreeMap<usize, bool>,
    /// A decision was applied to the editor and the conflict is settled.
    pub resolved: bool,
}

impl ConflictItem {
    pub fn new(
        primitive: PrimitiveRef,
        server: Option<DataSet>,
        server_version: u32,
        my_version: u32,
    ) -> Self {
        Self {
            primitive,
            server,
            server_version,
            my_version,
            kind: ConflictKind::ModifyModify,
            mine: None,
            merged: None,
            server_unknown: false,
            choice: None,
            tag_theirs: std::collections::BTreeMap::new(),
            geometry_theirs: None,
            member_theirs: std::collections::BTreeMap::new(),
            resolved: false,
        }
    }

    /// Fills in my version from the editor data and recomputes the default
    /// merged version. Called when the conflict window opens (and for the
    /// scripted demo state).
    pub fn with_local(mut self, data: &DataSet) -> Self {
        self.mine = live_subset(data, self.primitive);
        self.kind = match (&self.mine, &self.server) {
            (Some(_), None) if !self.server_unknown => ConflictKind::ServerDeleted,
            (None, Some(_)) => ConflictKind::LocalDeleted,
            _ => ConflictKind::ModifyModify,
        };
        self.merged = self.merged_data().ok().flatten();
        self
    }

    /// A short description of the server's side.
    pub fn server_summary(&self) -> String {
        if self.server_unknown {
            return "could not be fetched".to_owned();
        }
        match &self.server {
            Some(server) => primitive_data(server, self.primitive)
                .unwrap_or_else(|| "not in the server response".to_owned()),
            None => "deleted on the server".to_owned(),
        }
    }

    /// A short description of my side.
    pub fn mine_summary(&self) -> String {
        match &self.mine {
            Some(mine) => {
                primitive_data(mine, self.primitive).unwrap_or_else(|| "not local".to_owned())
            }
            None => "deleted by me".to_owned(),
        }
    }

    /// The tag rows of this conflict: the union of both tag sets.
    pub fn tag_rows(&self) -> Vec<ConflictTagRow> {
        let wow = |data: Option<&DataSet>| -> Tags {
            data.and_then(|data| tags_of(data, self.primitive))
                .cloned()
                .unwrap_or_default()
        };
        let mine = wow(self.mine.as_ref());
        let theirs = wow(self.server.as_ref());
        let mut keys: Vec<&str> = mine.iter().map(|(key, _)| key).collect();
        for (key, _) in theirs.iter() {
            if !keys.contains(&key) {
                keys.push(key);
            }
        }
        keys.into_iter()
            .map(|key| ConflictTagRow::of(key, mine.get(key), theirs.get(key)))
            .collect()
    }

    /// The two raw values of one tag.
    fn tag_values(&self, key: &str) -> (Option<&str>, Option<&str>) {
        let mine = self
            .mine
            .as_ref()
            .and_then(|data| tags_of(data, self.primitive))
            .and_then(|tags| tags.get(key));
        let theirs = self
            .server
            .as_ref()
            .and_then(|data| tags_of(data, self.primitive))
            .and_then(|tags| tags.get(key));
        (mine, theirs)
    }

    /// The side a tag takes when no override is set.
    fn default_tag_choice(&self, key: &str) -> ConflictChoice {
        let (mine, theirs) = self.tag_values(key);
        match self.choice {
            Some(ConflictChoice::KeepMine) => ConflictChoice::KeepMine,
            Some(ConflictChoice::KeepTheirs) => ConflictChoice::KeepTheirs,
            _ => {
                let merged = default_merged_tag(mine, theirs);
                if merged == theirs.map(str::to_owned)
                    && merged != mine.map(str::to_owned)
                {
                    ConflictChoice::KeepTheirs
                } else {
                    ConflictChoice::KeepMine
                }
            }
        }
    }

    /// The effective side of one tag: the override, else the coarse choice.
    pub fn tag_choice(&self, key: &str) -> ConflictChoice {
        match self.tag_theirs.get(key) {
            Some(true) => ConflictChoice::KeepTheirs,
            Some(false) => ConflictChoice::KeepMine,
            None => self.default_tag_choice(key),
        }
    }

    /// The value the merged primitive gets for one tag.
    pub fn merged_tag(&self, key: &str) -> Option<String> {
        let (mine, theirs) = self.tag_values(key);
        if let Some(their_wins) = self.tag_theirs.get(key) {
            return if *their_wins {
                theirs.map(str::to_owned)
            } else {
                mine.map(str::to_owned)
            };
        }
        match (mine, theirs) {
            (Some(m), Some(t)) if m == t => Some(m.to_owned()),
            (Some(m), Some(t)) => Some(match self.choice {
                Some(ConflictChoice::KeepTheirs) => t,
                _ => m,
            }
            .to_owned()),
            (Some(m), None) => Some(m.to_owned()),
            (None, Some(t)) => Some(t.to_owned()),
            (None, None) => None,
        }
    }

    /// Sets a per-tag override; one that matches the coarse choice is dropped.
    pub fn set_tag_choice(&mut self, key: &str, choice: ConflictChoice) {
        if choice == ConflictChoice::UseMerged || choice == self.default_tag_choice(key) {
            self.tag_theirs.remove(key);
        } else {
            self.tag_theirs
                .insert(key.to_owned(), choice == ConflictChoice::KeepTheirs);
        }
    }

    /// The geometry side: the override, else the coarse choice (a merged
    /// default reads as mine; [`ConflictItem::takes_merged_geometry`] decides).
    pub fn geometry_choice(&self) -> ConflictChoice {
        match self.geometry_theirs {
            Some(true) => ConflictChoice::KeepTheirs,
            Some(false) => ConflictChoice::KeepMine,
            None => match self.choice {
                Some(ConflictChoice::KeepTheirs) => ConflictChoice::KeepTheirs,
                _ => ConflictChoice::KeepMine,
            },
        }
    }

    /// Whether the geometry takes the merged membership: no override and no
    /// coarse side pinned.
    pub fn takes_merged_geometry(&self) -> bool {
        self.geometry_theirs.is_none()
            && !matches!(
                self.choice,
                Some(ConflictChoice::KeepMine | ConflictChoice::KeepTheirs)
            )
    }

    pub fn set_geometry_choice(&mut self, choice: ConflictChoice) {
        let default = match self.choice {
            Some(ConflictChoice::KeepTheirs) => ConflictChoice::KeepTheirs,
            _ => ConflictChoice::KeepMine,
        };
        self.geometry_theirs = if choice == ConflictChoice::UseMerged || choice == default {
            None
        } else {
            Some(choice == ConflictChoice::KeepTheirs)
        };
    }

    /// The effective side of one relation member (index in the longer list).
    pub fn member_choice(&self, index: usize) -> ConflictChoice {
        match self.member_theirs.get(&index) {
            Some(true) => ConflictChoice::KeepTheirs,
            Some(false) => ConflictChoice::KeepMine,
            None => self.geometry_choice(),
        }
    }

    /// Sets one member override; one that matches the geometry default is dropped.
    pub fn set_member_choice(&mut self, index: usize, choice: ConflictChoice) {
        if choice == ConflictChoice::UseMerged || self.geometry_choice() == choice {
            self.member_theirs.remove(&index);
        } else {
            self.member_theirs
                .insert(index, choice == ConflictChoice::KeepTheirs);
        }
    }

    /// Sets the default and clears every per-field override.
    pub fn set_default_choice(&mut self, choice: ConflictChoice) {
        self.choice = Some(choice);
        self.tag_theirs.clear();
        self.geometry_theirs = None;
        self.member_theirs.clear();
    }

    /// True when every field follows `choice` (no override disagrees).
    pub fn follows(&self, choice: ConflictChoice) -> bool {
        if choice == ConflictChoice::UseMerged {
            return self.tag_theirs.is_empty()
                && self.geometry_theirs.is_none()
                && self.member_theirs.is_empty();
        }
        let theirs = choice == ConflictChoice::KeepTheirs;
        self.tag_theirs.values().all(|value| *value == theirs)
            && self.geometry_theirs.is_none_or(|value| value == theirs)
            && self.member_theirs.values().all(|value| *value == theirs)
    }

    /// The membership of a way (nodes) or relation (members): my list, the
    /// server's and the merged one.
    pub fn membership(&self) -> Option<MembershipSummary> {
        let mine = self.mine.as_ref();
        let theirs = self.server.as_ref();
        let labels = |data: Option<&DataSet>| -> Vec<String> {
            let Some(data) = data else {
                return Vec::new();
            };
            match self.primitive {
                PrimitiveRef::Node(_) => Vec::new(),
                PrimitiveRef::Way(id) => data
                    .way(id)
                    .map(|way| way.nodes.iter().map(|node| format!("node {node}")).collect())
                    .unwrap_or_default(),
                PrimitiveRef::Relation(id) => data
                    .relation(id)
                    .map(|relation| relation.members.iter().map(member_label).collect())
                    .unwrap_or_default(),
            }
        };
        if matches!(self.primitive, PrimitiveRef::Node(_)) {
            return None;
        }
        let mine = labels(mine);
        let theirs = labels(theirs);
        let merged = if self.kind == ConflictKind::ModifyModify {
            merge_sequences(&mine, &theirs)
        } else {
            mine.clone()
        };
        Some(MembershipSummary {
            mine,
            theirs,
            merged,
        })
    }

    /// Builds the primitive a merged resolution writes: tags merged per the
    /// choices, membership merged, at the server version. `None` means the
    /// resolution deletes the primitive. Referenced primitives missing locally
    /// are copied from the server response.
    pub fn merged_data(&self) -> Result<Option<DataSet>, String> {
        if self.server_unknown {
            return self.mine.clone().map(Some).ok_or_else(|| {
                "the server version is unknown and I have no local version".to_owned()
            });
        }
        match self.kind {
            ConflictKind::ServerDeleted => {
                let Some(mine) = self.mine.as_ref() else {
                    return Ok(None);
                };
                if self.geometry_choice() == ConflictChoice::KeepTheirs {
                    return Ok(None);
                }
                if self.server_version == 0 {
                    return Err("the server version is unknown".to_owned());
                }
                let mut kept = mine.clone();
                set_version(&mut kept, self.primitive, self.server_version);
                set_deleted(&mut kept, self.primitive, false);
                set_modified(&mut kept, self.primitive, true);
                Ok(Some(kept))
            }
            ConflictKind::LocalDeleted => {
                let Some(server) = self.server.as_ref() else {
                    return Ok(None);
                };
                if self.geometry_choice() == ConflictChoice::KeepTheirs {
                    Ok(Some(server.clone()))
                } else {
                    Ok(None)
                }
            }
            ConflictKind::ModifyModify => self.merge_both(),
        }
    }

    fn merge_both(&self) -> Result<Option<DataSet>, String> {
        let (Some(mine), Some(theirs)) = (self.mine.as_ref(), self.server.as_ref()) else {
            return Ok(self.mine.clone().or_else(|| self.server.clone()));
        };
        let mut resolved = DataSet::default();
        match self.primitive {
            PrimitiveRef::Node(id) => {
                let local = mine
                    .node(id)
                    .ok_or_else(|| format!("node {id} is not local"))?;
                let remote = theirs
                    .node(id)
                    .ok_or_else(|| format!("node {id} is not in the server response"))?;
                let mut node = local.clone();
                node.tags = self.merged_tag_set(&local.tags, &remote.tags);
                if self.geometry_choice() == ConflictChoice::KeepTheirs {
                    node.lat = remote.lat;
                    node.lon = remote.lon;
                }
                node.meta.version = remote.meta.version;
                node.modified = true;
                node.deleted = false;
                resolved.insert_node(node);
            }
            PrimitiveRef::Way(id) => {
                let local = mine
                    .way(id)
                    .ok_or_else(|| format!("way {id} is not local"))?;
                let remote = theirs
                    .way(id)
                    .ok_or_else(|| format!("way {id} is not in the server response"))?;
                let mut way = local.clone();
                way.tags = self.merged_tag_set(&local.tags, &remote.tags);
                way.nodes = if let Some(their_wins) = self.geometry_theirs {
                    if their_wins {
                        remote.nodes.clone()
                    } else {
                        local.nodes.clone()
                    }
                } else {
                    match self.choice {
                        Some(ConflictChoice::KeepMine) => local.nodes.clone(),
                        Some(ConflictChoice::KeepTheirs) => remote.nodes.clone(),
                        _ => merge_sequences(&local.nodes, &remote.nodes),
                    }
                };
                way.meta.version = remote.meta.version;
                way.modified = true;
                way.deleted = false;
                for node in &way.nodes {
                    if self
                        .mine
                        .as_ref()
                        .is_none_or(|mine| mine.node(*node).is_none())
                        && let Some(node) = theirs.node(*node)
                    {
                        resolved.insert_node(node.clone());
                    }
                }
                resolved.insert_way(way);
            }
            PrimitiveRef::Relation(id) => {
                let local = mine
                    .relation(id)
                    .ok_or_else(|| format!("relation {id} is not local"))?;
                let remote = theirs
                    .relation(id)
                    .ok_or_else(|| format!("relation {id} is not in the server response"))?;
                let mut relation = local.clone();
                relation.tags = self.merged_tag_set(&local.tags, &remote.tags);
                relation.members = if self.takes_merged_geometry() && self.member_theirs.is_empty()
                {
                    merge_sequences(&local.members, &remote.members)
                } else {
                    let count = local.members.len().max(remote.members.len());
                    let mut members = Vec::new();
                    for index in 0..count {
                        let member = match self.member_choice(index) {
                            ConflictChoice::KeepMine => local.members.get(index),
                            _ => remote.members.get(index),
                        };
                        if let Some(member) = member {
                            members.push(member.clone());
                        }
                    }
                    members
                };
                relation.meta.version = remote.meta.version;
                relation.modified = true;
                relation.deleted = false;
                for member in &relation.members {
                    match member.kind.as_str() {
                        "node" if mine.node(member.id).is_none() => {
                            if let Some(node) = theirs.node(member.id) {
                                resolved.insert_node(node.clone());
                            }
                        }
                        "way" if mine.way(member.id).is_none() => {
                            if let Some(way) = theirs.way(member.id) {
                                resolved.insert_way(way.clone());
                            }
                        }
                        "relation" if mine.relation(member.id).is_none() => {
                            if let Some(relation) = theirs.relation(member.id) {
                                resolved.insert_relation(relation.clone());
                            }
                        }
                        _ => {}
                    }
                }
                resolved.insert_relation(relation);
            }
        }
        Ok(Some(resolved))
    }

    fn merged_tag_set(&self, mine: &Tags, theirs: &Tags) -> Tags {
        let mut tags = Tags::new();
        let mut keys: Vec<&str> = mine.iter().map(|(key, _)| key).collect();
        for (key, _) in theirs.iter() {
            if !keys.contains(&key) {
                keys.push(key);
            }
        }
        for key in keys {
            if let Some(value) = self.merged_tag(key) {
                tags.put(key, value);
            }
        }
        tags
    }

    /// A signature of the case, used by "apply to all identical cases": the
    /// conflict kind, the primitive type and the set of differing tag keys.
    pub fn case_signature(&self) -> (ConflictKind, &'static str, Vec<String>) {
        let mut keys: Vec<String> = self
            .tag_rows()
            .into_iter()
            .filter(|row| row.needs_decision())
            .map(|row| row.key)
            .collect();
        keys.sort();
        (self.kind, self.primitive.kind(), keys)
    }
}

/// The membership lists of one conflict.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MembershipSummary {
    pub mine: Vec<String>,
    pub theirs: Vec<String>,
    pub merged: Vec<String>,
}

impl MembershipSummary {
    /// Entries the merged list added over mine.
    pub fn added(&self) -> Vec<&str> {
        self.merged
            .iter()
            .filter(|entry| !self.mine.contains(entry))
            .map(String::as_str)
            .collect()
    }

    /// Entries of mine the merged list dropped.
    pub fn removed(&self) -> Vec<&str> {
        self.mine
            .iter()
            .filter(|entry| !self.merged.contains(entry))
            .map(String::as_str)
            .collect()
    }

    /// One line for the merge window, e.g. `2 -> 3 -> 3 (+1: node 3)`.
    /// Plain ASCII on purpose: the bundled proportional font has no arrow
    /// glyph, so `→` would render as a tofu box.
    pub fn summary(&self) -> String {
        let mut text = format!(
            "{} -> {} -> {}",
            self.mine.len(),
            self.theirs.len(),
            self.merged.len()
        );
        let added = self.added();
        let removed = self.removed();
        if !added.is_empty() {
            text.push_str(&format!(" (+{}: {})", added.len(), added.join(", ")));
        }
        if !removed.is_empty() {
            text.push_str(&format!(" (-{}: {})", removed.len(), removed.join(", ")));
        }
        text
    }
}

/// Merges two ordered lists: common entries keep their order, and the entries
/// between two common ones are unioned (mine first, then the server's new
/// ones). Used for way node lists and relation member lists.
pub fn merge_sequences<T: Clone + PartialEq>(mine: &[T], theirs: &[T]) -> Vec<T> {
    if mine == theirs {
        return mine.to_vec();
    }
    // Longest common subsequence table, then walk it back into anchor pairs.
    let mut lengths = vec![vec![0usize; theirs.len() + 1]; mine.len() + 1];
    for (i, m) in mine.iter().enumerate().rev() {
        for (j, t) in theirs.iter().enumerate().rev() {
            lengths[i][j] = if m == t {
                lengths[i + 1][j + 1] + 1
            } else {
                lengths[i + 1][j].max(lengths[i][j + 1])
            };
        }
    }
    let mut anchors = Vec::new();
    let (mut i, mut j) = (0, 0);
    while i < mine.len() && j < theirs.len() {
        if mine[i] == theirs[j] {
            anchors.push((i, j));
            i += 1;
            j += 1;
        } else if lengths[i + 1][j] >= lengths[i][j + 1] {
            i += 1;
        } else {
            j += 1;
        }
    }
    let mut merged = Vec::new();
    let (mut i, mut j) = (0, 0);
    for (anchor_i, anchor_j) in anchors {
        merge_gap(&mut merged, &mine[i..anchor_i], &theirs[j..anchor_j]);
        merged.push(mine[anchor_i].clone());
        i = anchor_i + 1;
        j = anchor_j + 1;
    }
    merge_gap(&mut merged, &mine[i..], &theirs[j..]);
    merged
}

fn merge_gap<T: Clone + PartialEq>(merged: &mut Vec<T>, mine: &[T], theirs: &[T]) {
    merged.extend(mine.iter().cloned());
    for entry in theirs {
        if !mine.contains(entry) && !merged.contains(entry) {
            merged.push(entry.clone());
        }
    }
}

/// The tag a key takes with no overrides: my change wins, a server-only tag is
/// taken over, a tag only I have stays.
pub fn default_merged_tag(mine: Option<&str>, theirs: Option<&str>) -> Option<String> {
    match (mine, theirs) {
        (Some(m), Some(t)) if m == t => Some(m.to_owned()),
        (Some(m), Some(_)) => Some(m.to_owned()),
        (Some(m), None) => Some(m.to_owned()),
        (None, Some(t)) => Some(t.to_owned()),
        (None, None) => None,
    }
}

/// The live version of one primitive as a one-primitive data set.
fn live_subset(data: &DataSet, primitive: PrimitiveRef) -> Option<DataSet> {
    let mut subset = DataSet::default();
    match primitive {
        PrimitiveRef::Node(id) => {
            subset.insert_node(data.node(id).filter(|node| !node.deleted)?.clone());
        }
        PrimitiveRef::Way(id) => {
            subset.insert_way(data.way(id).filter(|way| !way.deleted)?.clone());
        }
        PrimitiveRef::Relation(id) => {
            subset.insert_relation(data.relation(id).filter(|relation| !relation.deleted)?.clone());
        }
    }
    Some(subset)
}

fn tags_of(data: &DataSet, primitive: PrimitiveRef) -> Option<&Tags> {
    match primitive {
        PrimitiveRef::Node(id) => data.node(id).filter(|node| !node.deleted).map(|node| &node.tags),
        PrimitiveRef::Way(id) => data.way(id).filter(|way| !way.deleted).map(|way| &way.tags),
        PrimitiveRef::Relation(id) => data
            .relation(id)
            .filter(|relation| !relation.deleted)
            .map(|relation| &relation.tags),
    }
}

fn set_version(data: &mut DataSet, primitive: PrimitiveRef, version: u32) {
    match primitive {
        PrimitiveRef::Node(id) => {
            if let Some(node) = data.node_mut(id) {
                node.meta.version = version;
            }
        }
        PrimitiveRef::Way(id) => {
            if let Some(way) = data.way_mut(id) {
                way.meta.version = version;
            }
        }
        PrimitiveRef::Relation(id) => {
            if let Some(relation) = data.relation_mut(id) {
                relation.meta.version = version;
            }
        }
    }
}

fn set_deleted(data: &mut DataSet, primitive: PrimitiveRef, deleted: bool) {
    match primitive {
        PrimitiveRef::Node(id) => {
            if let Some(node) = data.node_mut(id) {
                node.deleted = deleted;
            }
        }
        PrimitiveRef::Way(id) => {
            if let Some(way) = data.way_mut(id) {
                way.deleted = deleted;
            }
        }
        PrimitiveRef::Relation(id) => {
            if let Some(relation) = data.relation_mut(id) {
                relation.deleted = deleted;
            }
        }
    }
}

fn set_modified(data: &mut DataSet, primitive: PrimitiveRef, modified: bool) {
    match primitive {
        PrimitiveRef::Node(id) => {
            if let Some(node) = data.node_mut(id) {
                node.modified = modified;
            }
        }
        PrimitiveRef::Way(id) => {
            if let Some(way) = data.way_mut(id) {
                way.modified = modified;
            }
        }
        PrimitiveRef::Relation(id) => {
            if let Some(relation) = data.relation_mut(id) {
                relation.modified = modified;
            }
        }
    }
}

/// The version and a tag/coordinate summary of one primitive in a data set.
pub fn primitive_data(data: &DataSet, primitive: PrimitiveRef) -> Option<String> {
    let (version, tags) = match primitive {
        PrimitiveRef::Node(id) => {
            let node = data.node(id)?;
            (
                node.meta.version,
                format!(
                    "{:.7}, {:.7}  {}",
                    node.lat,
                    node.lon,
                    tag_summary(&node.tags)
                ),
            )
        }
        PrimitiveRef::Way(id) => {
            let way = data.way(id)?;
            (
                way.meta.version,
                format!("{} nodes  {}", way.nodes.len(), tag_summary(&way.tags)),
            )
        }
        PrimitiveRef::Relation(id) => {
            let relation = data.relation(id)?;
            (
                relation.meta.version,
                format!(
                    "{} members  {}",
                    relation.members.len(),
                    tag_summary(&relation.tags)
                ),
            )
        }
    };
    Some(format!("version {version}: {tags}"))
}

pub fn tag_summary(tags: &Tags) -> String {
    let text = tags
        .sorted()
        .iter()
        .take(4)
        .map(|(key, value)| format!("{key}={value}"))
        .collect::<Vec<_>>()
        .join(", ");
    if tags.len() > 4 {
        format!("{text}, ...")
    } else {
        text
    }
}

/// One relation member as a short label, e.g. `way 10 outer`.
pub fn member_label(member: &Member) -> String {
    if member.role.is_empty() {
        format!("{} {}", member.kind, member.id)
    } else {
        format!("{} {} {}", member.kind, member.id, member.role)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rosm_core::model::{Node, Way};

    fn node(id: i64, lat: f64, lon: f64, version: u32) -> Node {
        let mut node = Node::new(id, lat, lon);
        node.meta.version = version;
        node
    }

    fn item_with(
        mine: DataSet,
        server: DataSet,
        primitive: PrimitiveRef,
        server_version: u32,
    ) -> ConflictItem {
        ConflictItem::new(
            primitive,
            Some(server),
            server_version,
            mine.node(primitive.id())
                .map(|node| node.meta.version)
                .unwrap_or(0),
        )
        .with_local(&mine)
    }

    #[test]
    fn a_changed_tag_keeps_mine_and_a_server_only_tag_is_taken() {
        let mut mine = DataSet::default();
        let mut local = node(1, 1.0, 2.0, 1);
        local.tags.put("name", "mine");
        local.tags.put("highway", "crossing");
        mine.insert_node(local);
        let mut server = DataSet::default();
        let mut remote = node(1, 1.0, 2.0, 3);
        remote.tags.put("name", "theirs");
        remote.tags.put("amenity", "cafe");
        server.insert_node(remote);
        let item = item_with(mine, server, PrimitiveRef::Node(1), 3);

        assert_eq!(item.kind, ConflictKind::ModifyModify);
        let rows = item.tag_rows();
        let row = |key: &str| rows.iter().find(|row| row.key == key).unwrap();
        assert_eq!(row("name").diff, TagDiff::Changed);
        assert_eq!(row("highway").diff, TagDiff::MineOnly);
        assert_eq!(row("amenity").diff, TagDiff::TheirOnly);
        assert_eq!(item.merged_tag("name").as_deref(), Some("mine"));
        assert_eq!(item.merged_tag("highway").as_deref(), Some("crossing"));
        assert_eq!(item.merged_tag("amenity").as_deref(), Some("cafe"));

        let merged = item.merged_data().unwrap().unwrap();
        let merged = merged.node(1).unwrap();
        assert_eq!(merged.tags.get("name"), Some("mine"));
        assert_eq!(merged.tags.get("amenity"), Some("cafe"));
        assert_eq!(merged.meta.version, 3);
        assert!(merged.modified);
    }

    #[test]
    fn a_tag_override_takes_the_server_value_or_removes_the_tag() {
        let mut mine = DataSet::default();
        let mut local = node(1, 1.0, 2.0, 1);
        local.tags.put("name", "mine");
        local.tags.put("keep", "yes");
        mine.insert_node(local);
        let mut server = DataSet::default();
        let mut remote = node(1, 1.0, 2.0, 3);
        remote.tags.put("name", "theirs");
        server.insert_node(remote);
        let mut item = item_with(mine, server, PrimitiveRef::Node(1), 3);

        item.set_tag_choice("name", ConflictChoice::KeepTheirs);
        assert_eq!(item.merged_tag("name").as_deref(), Some("theirs"));
        item.set_tag_choice("keep", ConflictChoice::KeepTheirs);
        assert_eq!(item.merged_tag("keep"), None, "an override can remove a tag");
        // Back to the coarse choice drops the overrides again.
        item.set_default_choice(ConflictChoice::KeepMine);
        assert_eq!(item.merged_tag("name").as_deref(), Some("mine"));
        assert_eq!(item.merged_tag("keep").as_deref(), Some("yes"));
    }

    #[test]
    fn a_server_deletion_is_a_delete_vs_modify_conflict() {
        let mut mine = DataSet::default();
        let mut local = node(1, 1.0, 2.0, 1);
        local.tags.put("name", "mine");
        local.modified = true;
        mine.insert_node(local);
        let mut item = ConflictItem::new(PrimitiveRef::Node(1), None, 3, 1).with_local(&mine);

        assert_eq!(item.kind, ConflictKind::ServerDeleted);
        let merged = item.merged_data().unwrap().unwrap();
        let merged = merged.node(1).unwrap();
        assert_eq!(merged.meta.version, 3);
        assert!(!merged.deleted);
        assert_eq!(merged.tags.get("name"), Some("mine"));

        item.set_geometry_choice(ConflictChoice::KeepTheirs);
        assert!(item.merged_data().unwrap().is_none(), "accept the deletion");
    }

    #[test]
    fn a_way_membership_merges_the_server_nodes() {
        let mut mine = DataSet::default();
        let mut local = Way::new(10);
        local.nodes = vec![1, 2];
        local.meta.version = 1;
        mine.insert_way(local);
        let mut server = DataSet::default();
        let mut remote = Way::new(10);
        remote.nodes = vec![1, 2, 3];
        remote.meta.version = 4;
        server.insert_way(remote);

        let item = ConflictItem::new(PrimitiveRef::Way(10), Some(server), 4, 1)
            .with_local(&mine);
        assert_eq!(item.kind, ConflictKind::ModifyModify);
        let membership = item.membership().unwrap();
        assert_eq!(membership.mine, ["node 1", "node 2"]);
        assert_eq!(membership.theirs, ["node 1", "node 2", "node 3"]);
        assert_eq!(membership.merged, ["node 1", "node 2", "node 3"]);
        assert_eq!(membership.added(), ["node 3"]);
        assert!(membership.summary().contains("+1"));
        // The bundled font has no arrow glyph, so the summary stays ASCII.
        assert!(
            membership.summary().is_ascii(),
            "{}",
            membership.summary()
        );

        let merged = item.merged_data().unwrap().unwrap();
        assert_eq!(merged.way(10).unwrap().nodes, [1, 2, 3]);
    }

    #[test]
    fn merging_sequences_keeps_both_orders() {
        assert_eq!(merge_sequences(&[1, 2], &[1, 2]), [1, 2]);
        assert_eq!(merge_sequences(&[1, 2], &[1, 2, 3]), [1, 2, 3]);
        assert_eq!(merge_sequences(&[1, 2, 3], &[1, 3]), [1, 2, 3]);
        assert_eq!(merge_sequences(&[1, 3], &[1, 2, 3]), [1, 2, 3]);
        assert_eq!(merge_sequences(&[2, 1], &[1, 2]), [2, 1]);
        assert_eq!(merge_sequences::<i64>(&[], &[1]), [1]);
    }

    #[test]
    fn a_local_deletion_defaults_to_deleting() {
        let mut mine = DataSet::default();
        let mut local = node(1, 1.0, 2.0, 1);
        local.deleted = true;
        mine.insert_node(local);
        let mut server = DataSet::default();
        server.insert_node(node(1, 5.0, 6.0, 3));
        let mut item = ConflictItem::new(PrimitiveRef::Node(1), Some(server), 3, 1)
            .with_local(&mine);
        assert_eq!(item.kind, ConflictKind::LocalDeleted);
        assert!(item.merged_data().unwrap().is_none());
        item.set_geometry_choice(ConflictChoice::KeepTheirs);
        let merged = item.merged_data().unwrap().unwrap();
        assert_eq!(merged.node(1).unwrap().lat, 5.0);
    }
}
