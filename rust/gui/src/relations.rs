//! Relation editor state.
//!
//! The editor is a window over one relation: a member table with roles, plus
//! the row selection and the draft role used when adding members. The drafts
//! are kept here so typing a role never commits one undo entry per keystroke.

use crate::osm::{DataSet, Member, PrimitiveRef, Relation};

/// How complete one member object is, JOSM's `isIncomplete()` plus "not in
/// the data set at all".
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemberState {
    /// The object and everything it refers to is in the data set.
    Present,
    /// The object is there but part of it is not: a way without its nodes, a
    /// relation without its members, or a member of a nested relation.
    Incomplete,
    /// The object is not in the data set (or is deleted).
    Missing,
}

impl MemberState {
    /// The short marker the member table shows after a member.
    pub fn label(self) -> &'static str {
        match self {
            Self::Present => "",
            Self::Incomplete => "incomplete",
            Self::Missing => "missing",
        }
    }
}

/// Whether one primitive is fully downloaded, JOSM's incomplete check.
///
/// A way is incomplete while any of its nodes is absent, and a relation while
/// any of its members is absent or incomplete (nested relations included, with
/// a cycle guard). Unsaved objects (negative ids) and deleted objects are
/// never download targets: an unsaved object is reported as present so a
/// download never asks the server for an id it cannot know.
pub fn member_state(data: &DataSet, primitive: PrimitiveRef) -> MemberState {
    let mut path = std::collections::HashSet::new();
    member_state_inner(data, primitive, &mut path)
}

fn member_state_inner(
    data: &DataSet,
    primitive: PrimitiveRef,
    path: &mut std::collections::HashSet<i64>,
) -> MemberState {
    if primitive.id() < 0 {
        return MemberState::Present;
    }
    let deleted = match primitive {
        PrimitiveRef::Node(id) => data.node(id).is_none_or(|node| node.deleted),
        PrimitiveRef::Way(id) => data.way(id).is_none_or(|way| way.deleted),
        PrimitiveRef::Relation(id) => data.relation(id).is_none_or(|relation| relation.deleted),
    };
    if deleted {
        return MemberState::Missing;
    }
    match primitive {
        PrimitiveRef::Node(_) => MemberState::Present,
        PrimitiveRef::Way(id) => {
            let Some(way) = data.way(id) else {
                return MemberState::Missing;
            };
            if way.nodes.is_empty()
                || way.nodes.iter().any(|node| {
                    *node >= 0 && data.node(*node).is_none_or(|node| node.deleted)
                })
            {
                MemberState::Incomplete
            } else {
                MemberState::Present
            }
        }
        PrimitiveRef::Relation(id) => {
            if !path.insert(id) {
                // A relation cycle: the members seen so far were present.
                return MemberState::Present;
            }
            let state = match data.relation(id) {
                None => MemberState::Missing,
                Some(relation) if relation.members.is_empty() => MemberState::Incomplete,
                Some(relation) => {
                    if relation.members.iter().any(|member| {
                        member_state_inner(data, member_ref(member), path) != MemberState::Present
                    }) {
                        MemberState::Incomplete
                    } else {
                        MemberState::Present
                    }
                }
            };
            path.remove(&id);
            state
        }
    }
}

/// One row of the relation tree: a member, whether it is downloaded, and the
/// members of a nested relation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemberNode {
    pub kind: String,
    pub id: i64,
    pub role: String,
    pub present: bool,
    pub children: Vec<MemberNode>,
}

impl MemberNode {
    pub fn primitive(&self) -> PrimitiveRef {
        match self.kind.as_str() {
            "node" => PrimitiveRef::Node(self.id),
            "way" => PrimitiveRef::Way(self.id),
            _ => PrimitiveRef::Relation(self.id),
        }
    }

    pub fn label(&self) -> String {
        if self.role.is_empty() {
            format!("{} {}", self.kind, self.id)
        } else {
            format!("{} {} ({})", self.kind, self.id, self.role)
        }
    }
}

/// Walks a relation's members into a tree, expanding nested relations and
/// stopping at cycles or eight levels.
pub fn relation_tree(data: &DataSet, id: i64) -> Vec<MemberNode> {
    let mut path = std::collections::HashSet::new();
    path.insert(id);
    relation_tree_inner(data, id, &mut path, 0)
}

fn relation_tree_inner(
    data: &DataSet,
    id: i64,
    path: &mut std::collections::HashSet<i64>,
    depth: usize,
) -> Vec<MemberNode> {
    let Some(relation) = data.relation(id) else {
        return Vec::new();
    };
    relation
        .members
        .iter()
        .map(|member| {
            let primitive = member_ref(member);
            let present = crate::osm::is_live(data, primitive);
            let mut children = Vec::new();
            if member.kind == "relation" && depth < 8 && path.insert(member.id) {
                children = relation_tree_inner(data, member.id, path, depth + 1);
                path.remove(&member.id);
            }
            MemberNode {
                kind: member.kind.clone(),
                id: member.id,
                role: member.role.clone(),
                present,
                children,
            }
        })
        .collect()
}

fn member_ref(member: &Member) -> PrimitiveRef {
    match member.kind.as_str() {
        "node" => PrimitiveRef::Node(member.id),
        "way" => PrimitiveRef::Way(member.id),
        _ => PrimitiveRef::Relation(member.id),
    }
}

/// The move a drop performs: a dragged member row dropped on `target` moves
/// there. `None` for a drop on itself or an out-of-range row, so a drag never
/// pushes an empty undo step.
pub fn drop_move(from: usize, target: usize, len: usize) -> Option<(usize, usize)> {
    (from != target && from < len && target < len).then_some((from, target))
}

/// Numbers the roles of a batch of added route members: the first member with
/// a role keeps it, later members with the same role get `role_2`, `role_3`,
/// ... continuing after the numbers the relation already uses. Empty roles
/// (plain route ways) are left alone.
pub fn number_route_roles(existing: &[Member], added: &mut [Member]) {
    use std::collections::HashMap;
    // Highest number taken per role family: "stop" takes 1, "stop_2" takes 2.
    let mut used: HashMap<String, usize> = HashMap::new();
    let mut note = |role: &str| {
        if role.is_empty() {
            return;
        }
        let (base, number) = split_role_number(role);
        let entry = used.entry(base.to_owned()).or_insert(0);
        *entry = (*entry).max(number);
    };
    for member in existing {
        note(&member.role);
    }
    for member in added {
        if member.role.is_empty() {
            continue;
        }
        let (base, own) = split_role_number(&member.role);
        let base = base.to_owned();
        let entry = used.entry(base.clone()).or_insert(0);
        if own > *entry {
            *entry = own;
        } else {
            *entry += 1;
            member.role = format!("{base}_{}", *entry);
        }
    }
}

/// Splits `stop_2` into `("stop", 2)`; a role without a numeric suffix is
/// `(role, 1)`.
fn split_role_number(role: &str) -> (&str, usize) {
    if let Some((base, suffix)) = role.rsplit_once('_')
        && let Ok(number) = suffix.parse::<usize>()
        && number > 0
    {
        return (base, number);
    }
    (role, 1)
}

/// Parses a typed member reference: `n123`, `w123`, `r123`, the long forms
/// `node 123` / `way:123` / `relation=123`, or a bare id for a node (JOSM's
/// add-member dialog default). Returns the member kind and id.
pub fn parse_member_reference(input: &str) -> Result<(String, i64), String> {
    let text = input.trim().to_ascii_lowercase();
    if text.is_empty() {
        return Err("Type a member id like n123, w123 or r123".to_owned());
    }
    let (kind, rest) = if let Some(rest) = text.strip_prefix("node") {
        ("node", rest)
    } else if let Some(rest) = text.strip_prefix("way") {
        ("way", rest)
    } else if let Some(rest) = text.strip_prefix("relation") {
        ("relation", rest)
    } else {
        match text.split_at(1) {
            ("n", rest) => ("node", rest),
            ("w", rest) => ("way", rest),
            ("r", rest) => ("relation", rest),
            _ => ("node", text.as_str()),
        }
    };
    let number = rest.trim_start_matches([':', ' ', '=']).trim();
    let id: i64 = number
        .parse()
        .map_err(|_| format!("{input:?} is not a member id (use n123, w123 or r123)"))?;
    Ok((kind.to_owned(), id))
}

/// One token of the member filter; see [`member_matches`].
fn member_matches_token(member: &Member, token: &str) -> bool {
    if let Some(rest) = token.strip_prefix('-') {
        return !rest.is_empty() && !member_matches_token(member, rest);
    }
    let kind = member.kind.to_lowercase();
    let role = member.role.to_lowercase();
    let id = member.id.to_string();
    // type:way / role:outer / id:10, and the `=` spelling.
    if let Some((key, value)) = token.split_once([':', '=']) {
        return match key {
            "type" | "kind" => kind.contains(value),
            "role" => role.contains(value),
            "id" => id.contains(value),
            _ => false,
        };
    }
    // n10 / w10 / r10 name one primitive exactly.
    let (prefix, number) = token.split_at(1);
    if let Ok(number) = number.parse::<i64>() {
        let named_kind = match prefix {
            "n" => Some("node"),
            "w" => Some("way"),
            "r" => Some("relation"),
            _ => None,
        };
        if let Some(named_kind) = named_kind {
            return kind == named_kind && member.id == number;
        }
    }
    kind.contains(token) || id.contains(token) || role.contains(token)
}

/// Whether a member matches a filter string, the grammar of the relation
/// editor's member table: whitespace-separated tokens that must all match.
pub fn member_matches(member: &Member, filter: &str) -> bool {
    let filter = filter.trim().to_lowercase();
    if filter.is_empty() {
        return true;
    }
    filter
        .split_whitespace()
        .all(|token| member_matches_token(member, token))
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RelationEditor {
    /// Relation being edited.
    pub target: Option<i64>,
    /// Draft role for every member row, parallel to the relation's members.
    pub roles: Vec<String>,
    /// Rows ticked in the member table.
    pub selected: Vec<usize>,
    /// Role given to newly added members.
    pub new_role: String,
    /// Filter for the member table (kind, id or role).
    pub member_filter: String,
    /// The member row under the pointer, highlighted on the map.
    pub hover_member: Option<PrimitiveRef>,
    /// Draft of the "add by id" field.
    pub add_id: String,
}

impl RelationEditor {
    pub fn open(&mut self, id: i64, relation: &Relation) {
        self.target = Some(id);
        self.selected.clear();
        self.new_role.clear();
        self.member_filter.clear();
        self.hover_member = None;
        self.add_id.clear();
        self.roles = relation
            .members
            .iter()
            .map(|member| member.role.clone())
            .collect();
    }

    /// Whether a member row matches the table filter.
    ///
    /// The filter is a list of whitespace-separated tokens, all of which must
    /// match (JOSM search style): plain text matches the kind, id or role;
    /// `type:way`, `role:outer` and `id:10` match one field; `n10`, `w10` and
    /// `r10` match one primitive; a leading `-` negates a token.
    pub fn member_visible(&self, member: &Member) -> bool {
        member_matches(member, &self.member_filter)
    }

    pub fn close(&mut self) {
        self.target = None;
        self.selected.clear();
        self.roles.clear();
        self.hover_member = None;
    }

    pub fn is_open(&self) -> bool {
        self.target.is_some()
    }

    /// Keeps the drafts aligned with the relation after an edit.
    pub fn sync(&mut self, relation: &Relation) {
        if self.roles.len() != relation.members.len() {
            self.roles = relation
                .members
                .iter()
                .map(|member| member.role.clone())
                .collect();
        }
        self.selected.retain(|index| *index < relation.members.len());
    }

    /// Reloads every draft from the relation (undo, redo, opening).
    pub fn reset(&mut self, relation: &Relation) {
        self.roles = relation
            .members
            .iter()
            .map(|member| member.role.clone())
            .collect();
        self.selected.retain(|index| *index < relation.members.len());
    }

    pub fn toggle(&mut self, index: usize) {
        if let Some(position) = self.selected.iter().position(|item| *item == index) {
            self.selected.remove(position);
        } else {
            self.selected.push(index);
        }
    }

    pub fn is_selected(&self, index: usize) -> bool {
        self.selected.contains(&index)
    }

    /// The role change of one row, if its draft differs from the relation.
    pub fn role_edit(&self, index: usize, relation: &Relation) -> Option<(usize, String)> {
        let draft = self.roles.get(index)?;
        let member = relation.members.get(index)?;
        (draft != &member.role).then(|| (index, draft.clone()))
    }

    /// Drops the drafts of removed rows.
    pub fn after_remove(&mut self, indices: &[usize]) {
        let mut sorted = indices.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        for index in sorted.into_iter().rev() {
            if index < self.roles.len() {
                self.roles.remove(index);
            }
        }
        self.selected.clear();
    }

    /// Moves the role draft with its member.
    pub fn after_move(&mut self, from: usize, to: usize) {
        if from < self.roles.len() && to < self.roles.len() && from != to {
            let role = self.roles.remove(from);
            self.roles.insert(to, role);
        }
        self.selected.clear();
    }

    /// Inserts drafts for members added at `index`.
    pub fn after_add(&mut self, index: usize, count: usize, role: &str) {
        let roles = vec![role.to_owned(); count];
        self.after_add_many(index, &roles);
    }

    /// Inserts one draft per added member, in member order.
    pub fn after_add_many(&mut self, index: usize, roles: &[String]) {
        for (offset, role) in roles.iter().enumerate() {
            let at = (index + offset).min(self.roles.len());
            self.roles.insert(at, role.clone());
        }
    }
}

/// Rank of a member type for sorting: nodes, then ways, then relations.
fn member_kind_rank(kind: &str) -> u8 {
    match kind {
        "node" => 0,
        "way" => 1,
        _ => 2,
    }
}

/// How the relation editor orders the member table. Every variant becomes a
/// permutation that is applied as one undoable core command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemberOrder {
    /// Member type, then id, then role (the original sort).
    TypeIdRole,
    /// Role, then member type and id.
    RoleId,
    /// Id, then member type and role.
    Id,
    /// The current order reversed.
    Reverse,
}

impl MemberOrder {
    /// The menu label of one ordering.
    pub fn label(self) -> &'static str {
        match self {
            Self::TypeIdRole => "by type, id and role",
            Self::RoleId => "by role then id",
            Self::Id => "by id",
            Self::Reverse => "reverse order",
        }
    }
}

/// Member indices in the requested order. The result is a permutation the
/// relation editor applies as one undoable command.
pub fn member_order(members: &[Member], order: MemberOrder) -> Vec<usize> {
    let mut indices: Vec<usize> = (0..members.len()).collect();
    match order {
        MemberOrder::Reverse => indices.reverse(),
        MemberOrder::TypeIdRole => indices.sort_by(|&left, &right| {
            let a = &members[left];
            let b = &members[right];
            member_kind_rank(&a.kind)
                .cmp(&member_kind_rank(&b.kind))
                .then(a.id.cmp(&b.id))
                .then(a.role.cmp(&b.role))
        }),
        MemberOrder::RoleId => indices.sort_by(|&left, &right| {
            let a = &members[left];
            let b = &members[right];
            a.role
                .cmp(&b.role)
                .then(member_kind_rank(&a.kind).cmp(&member_kind_rank(&b.kind)))
                .then(a.id.cmp(&b.id))
        }),
        MemberOrder::Id => indices.sort_by(|&left, &right| {
            let a = &members[left];
            let b = &members[right];
            a.id.cmp(&b.id)
                .then(member_kind_rank(&a.kind).cmp(&member_kind_rank(&b.kind)))
                .then(a.role.cmp(&b.role))
        }),
    }
    indices
}

/// Member indices sorted by type, id and role.
#[cfg(test)]
pub fn sorted_member_order(members: &[Member]) -> Vec<usize> {
    member_order(members, MemberOrder::TypeIdRole)
}

/// One parent-relation membership of a selected primitive.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Membership {
    pub primitive: PrimitiveRef,
    pub relation: i64,
    pub role: String,
}

/// The selected memberships grouped by parent relation, for the memberships
/// section under the tags and for the Relations dock panel rows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParentGroup {
    pub relation: i64,
    /// One entry per selected member: the primitive and its role there.
    pub members: Vec<(PrimitiveRef, String)>,
}

impl ParentGroup {
    /// Groups memberships by relation: relations ordered by id, members by
    /// primitive kind, id and role.
    pub fn group(memberships: impl IntoIterator<Item = Membership>) -> Vec<Self> {
        let mut groups: Vec<ParentGroup> = Vec::new();
        for membership in memberships {
            if let Some(group) = groups
                .iter_mut()
                .find(|group| group.relation == membership.relation)
            {
                group.members.push((membership.primitive, membership.role));
            } else {
                groups.push(ParentGroup {
                    relation: membership.relation,
                    members: vec![(membership.primitive, membership.role)],
                });
            }
        }
        groups.sort_by_key(|group| group.relation);
        for group in &mut groups {
            group.members.sort_by(|left, right| {
                primitive_rank(left.0)
                    .cmp(&primitive_rank(right.0))
                    .then(left.0.id().cmp(&right.0.id()))
                    .then(left.1.cmp(&right.1))
            });
        }
        groups
    }

    /// The distinct roles the selected members have here, sorted; an empty
    /// role is kept as an empty string.
    pub fn roles(&self) -> Vec<String> {
        let mut roles: Vec<String> = self
            .members
            .iter()
            .map(|(_, role)| role.clone())
            .collect();
        roles.sort();
        roles.dedup();
        roles
    }

    /// How many selected primitives are members here.
    pub fn selected_count(&self) -> usize {
        self.members.len()
    }
}

fn primitive_rank(primitive: PrimitiveRef) -> u8 {
    match primitive {
        PrimitiveRef::Node(_) => 0,
        PrimitiveRef::Way(_) => 1,
        PrimitiveRef::Relation(_) => 2,
    }
}

/// Display data of one relation, shared by the panel and the memberships
/// section.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RelationSummary {
    pub id: i64,
    pub name: Option<String>,
    /// The `type` tag (`multipolygon`, `route`, ...).
    pub kind: Option<String>,
    pub members: usize,
}

/// State of the Relations dock panel and of the dialogs it opens.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RelationsPanelState {
    /// The relation whose members the panel lists. Kept when a member row
    /// selects that member in the map (JOSM keeps the relation open).
    pub target: Option<i64>,
    /// Filter of the member list, same grammar as the relation editor.
    pub member_filter: String,
    /// The "add selection to relation" picker.
    pub add_open: bool,
    pub add_filter: String,
    pub add_target: Option<i64>,
    pub add_role: String,
    /// The "new relation" dialog opened from the panel or the tags section.
    pub new_open: bool,
    pub new_role: String,
    /// The "remove selection from relation" chooser.
    pub remove_open: bool,
}

impl RelationsPanelState {
    /// Closes the add flow and clears its drafts.
    pub fn close_add(&mut self) {
        self.add_open = false;
        self.add_filter.clear();
        self.add_target = None;
        self.add_role.clear();
    }

    /// Closes the new-relation dialog.
    pub fn close_new(&mut self) {
        self.new_open = false;
        self.new_role.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::osm::Member;

    fn relation() -> Relation {
        let mut relation = Relation::new(1);
        for (kind, id, role) in [("way", 10, "outer"), ("node", 2, "label")] {
            relation.members.push(Member {
                kind: kind.to_owned(),
                id,
                role: role.to_owned(),
            });
        }
        relation
    }

    #[test]
    fn the_member_filter_matches_kind_id_and_role() {
        let mut editor = RelationEditor::default();
        let relation = relation();
        editor.open(1, &relation);
        assert!(editor.member_visible(&relation.members[0]));
        editor.member_filter = "way".to_owned();
        assert!(editor.member_visible(&relation.members[0]));
        assert!(!editor.member_visible(&relation.members[1]));
        editor.member_filter = "label".to_owned();
        assert!(editor.member_visible(&relation.members[1]));
        editor.member_filter = "2".to_owned();
        assert!(editor.member_visible(&relation.members[1]));
        editor.open(1, &relation);
        assert!(editor.member_filter.is_empty(), "opening resets the filter");
    }

    #[test]
    fn the_member_filter_understands_search_tokens() {
        let relation = relation();
        let mut editor = RelationEditor::default();
        editor.open(1, &relation);
        let way = &relation.members[0];
        let node = &relation.members[1];

        editor.member_filter = "type:way".to_owned();
        assert!(editor.member_visible(way));
        assert!(!editor.member_visible(node));
        editor.member_filter = "kind=node".to_owned();
        assert!(editor.member_visible(node));
        assert!(!editor.member_visible(way));

        editor.member_filter = "role:label".to_owned();
        assert!(editor.member_visible(node));
        assert!(!editor.member_visible(way));
        editor.member_filter = "id:10".to_owned();
        assert!(editor.member_visible(way));
        assert!(!editor.member_visible(node));

        // Several tokens must all match.
        editor.member_filter = "type:way role:outer".to_owned();
        assert!(editor.member_visible(way));
        editor.member_filter = "type:way role:label".to_owned();
        assert!(!editor.member_visible(way));

        // Primitive shorthand names one object exactly.
        editor.member_filter = "w10".to_owned();
        assert!(editor.member_visible(way));
        assert!(!editor.member_visible(node));
        editor.member_filter = "n2".to_owned();
        assert!(editor.member_visible(node));
        assert!(!editor.member_visible(way));
        editor.member_filter = "n10".to_owned();
        assert!(!editor.member_visible(way), "the id must match the type too");

        // A leading minus negates one token.
        editor.member_filter = "-type:way".to_owned();
        assert!(!editor.member_visible(way));
        assert!(editor.member_visible(node));
    }

    #[test]
    fn route_roles_are_numbered_after_the_existing_ones() {
        let member = |kind: &str, id: i64, role: &str| Member {
            kind: kind.into(),
            id,
            role: role.into(),
        };
        let existing = vec![member("node", 1, "stop"), member("node", 2, "stop_2")];
        let mut added = vec![
            member("node", 3, "stop"),
            member("node", 4, "stop"),
            member("way", 5, ""),
            member("node", 6, "platform"),
            member("node", 7, "platform"),
        ];
        number_route_roles(&existing, &mut added);
        let roles: Vec<&str> = added.iter().map(|member| member.role.as_str()).collect();
        assert_eq!(roles, ["stop_3", "stop_4", "", "platform", "platform_2"]);
        // A batch with no existing members keeps the first plain role.
        let mut added = vec![member("node", 8, "stop"), member("node", 9, "stop")];
        number_route_roles(&[], &mut added);
        assert_eq!(added[0].role, "stop");
        assert_eq!(added[1].role, "stop_2");
        // An explicitly numbered role keeps its number.
        let mut added = vec![member("node", 10, "stop_7")];
        number_route_roles(&existing, &mut added);
        assert_eq!(added[0].role, "stop_7");
    }

    #[test]
    fn dropping_a_member_moves_it_unless_it_is_a_no_op() {
        assert_eq!(drop_move(2, 0, 4), Some((2, 0)));
        assert_eq!(drop_move(0, 3, 4), Some((0, 3)));
        assert_eq!(drop_move(1, 1, 4), None, "a drop on itself is no move");
        assert_eq!(drop_move(0, 4, 4), None, "past the end");
        assert_eq!(drop_move(4, 0, 4), None, "past the end");
    }

    #[test]
    fn member_references_parse_in_short_and_long_form() {
        assert_eq!(
            parse_member_reference("n123"),
            Ok(("node".to_owned(), 123))
        );
        assert_eq!(
            parse_member_reference("W45"),
            Ok(("way".to_owned(), 45))
        );
        assert_eq!(
            parse_member_reference("r-7"),
            Ok(("relation".to_owned(), -7))
        );
        assert_eq!(
            parse_member_reference("node 8"),
            Ok(("node".to_owned(), 8))
        );
        assert_eq!(
            parse_member_reference("way:9"),
            Ok(("way".to_owned(), 9))
        );
        assert_eq!(
            parse_member_reference("relation=10"),
            Ok(("relation".to_owned(), 10))
        );
        // A bare number is a node, like JOSM's add-member dialog.
        assert_eq!(parse_member_reference(" 11 "), Ok(("node".to_owned(), 11)));
        assert!(parse_member_reference("").is_err());
        assert!(parse_member_reference("x12").is_err());
        assert!(parse_member_reference("n12x").is_err());
    }

    #[test]
    fn sorting_orders_by_type_then_id_then_role() {
        let members = vec![
            Member {
                kind: "relation".into(),
                id: 1,
                role: String::new(),
            },
            Member {
                kind: "way".into(),
                id: 30,
                role: "outer".into(),
            },
            Member {
                kind: "node".into(),
                id: 5,
                role: String::new(),
            },
            Member {
                kind: "way".into(),
                id: 10,
                role: "inner".into(),
            },
            Member {
                kind: "way".into(),
                id: 10,
                role: "outer".into(),
            },
        ];
        assert_eq!(sorted_member_order(&members), vec![2, 3, 4, 1, 0]);
        assert!(sorted_member_order(&[]).is_empty());
    }

    #[test]
    fn the_ordering_variants_are_permutations() {
        let members = vec![
            Member {
                kind: "way".into(),
                id: 30,
                role: "outer".into(),
            },
            Member {
                kind: "node".into(),
                id: 5,
                role: "label".into(),
            },
            Member {
                kind: "way".into(),
                id: 10,
                role: "inner".into(),
            },
            Member {
                kind: "relation".into(),
                id: 1,
                role: "outer".into(),
            },
        ];
        // Role first, then type and id: inner, label, the way, the relation.
        assert_eq!(
            member_order(&members, MemberOrder::RoleId),
            vec![2, 1, 0, 3]
        );
        // Id first, whatever the type: 1, 5, 10, 30.
        assert_eq!(member_order(&members, MemberOrder::Id), vec![3, 1, 2, 0]);
        // Reverse is exactly the opposite of the current order.
        assert_eq!(member_order(&members, MemberOrder::Reverse), vec![3, 2, 1, 0]);
        assert_eq!(member_order(&members, MemberOrder::TypeIdRole), vec![1, 2, 0, 3]);
        assert!(member_order(&[], MemberOrder::Reverse).is_empty());
        assert_eq!(MemberOrder::Id.label(), "by id");
    }

    #[test]
    fn the_tree_expands_nested_relations_and_marks_missing_members() {
        let data = rosm_core::xml::parse_str(
            "<osm version='0.6'>
               <node id='1' lat='1' lon='1'/>
               <way id='10'><nd ref='1'/></way>
               <relation id='20'>
                 <member type='way' ref='10' role='outer'/>
                 <member type='relation' ref='21' role='sub'/>
                 <member type='node' ref='99' role='label'/>
               </relation>
               <relation id='21'>
                 <member type='node' ref='1' role=''/>
               </relation>
             </osm>",
        );
        let tree = relation_tree(&data, 20);
        assert_eq!(tree.len(), 3);
        assert!(tree[0].present);
        assert_eq!(tree[1].children.len(), 1);
        assert_eq!(tree[1].children[0].primitive(), PrimitiveRef::Node(1));
        assert!(!tree[2].present, "node 99 is not downloaded");
        assert!(tree[2].children.is_empty());
        assert!(relation_tree(&data, 404).is_empty());
    }

    #[test]
    fn the_tree_stops_at_a_cycle() {
        let data = rosm_core::xml::parse_str(
            "<osm version='0.6'>
               <relation id='1'><member type='relation' ref='2' role=''/></relation>
               <relation id='2'><member type='relation' ref='1' role=''/></relation>
             </osm>",
        );
        let tree = relation_tree(&data, 1);
        assert_eq!(tree.len(), 1);
        assert_eq!(tree[0].id, 2);
        assert_eq!(tree[0].children.len(), 1);
        assert_eq!(tree[0].children[0].id, 1);
        assert!(
            tree[0].children[0].children.is_empty(),
            "the cycle is cut at the repeated relation"
        );
    }

    #[test]
    fn open_loads_the_drafts_and_close_clears() {
        let mut editor = RelationEditor::default();
        editor.open(1, &relation());
        assert_eq!(editor.target, Some(1));
        assert_eq!(editor.roles, vec!["outer", "label"]);
        editor.close();
        assert!(!editor.is_open());
        assert!(editor.roles.is_empty());
    }

    #[test]
    fn role_edits_only_report_changes() {
        let mut editor = RelationEditor::default();
        let relation = relation();
        editor.open(1, &relation);
        assert_eq!(editor.role_edit(0, &relation), None);
        editor.roles[0] = "inner".to_owned();
        assert_eq!(
            editor.role_edit(0, &relation),
            Some((0, "inner".to_owned()))
        );
    }

    #[test]
    fn drafts_follow_add_move_and_remove() {
        let mut editor = RelationEditor::default();
        editor.open(1, &relation());
        editor.after_add(1, 1, "part");
        assert_eq!(editor.roles, vec!["outer", "part", "label"]);
        editor.after_move(0, 2);
        assert_eq!(editor.roles, vec!["part", "label", "outer"]);
        editor.after_remove(&[0, 2]);
        assert_eq!(editor.roles, vec!["label"]);
    }

    #[test]
    fn member_state_reports_missing_and_incomplete_objects() {
        let data = rosm_core::xml::parse_str(
            "<osm version='0.6'>
               <node id='1' lat='1' lon='1'/>
               <node id='2' lat='2' lon='2'/>
               <way id='10'><nd ref='1'/><nd ref='2'/></way>
               <way id='11'><nd ref='1'/><nd ref='99'/></way>
               <way id='12'/>
               <relation id='20'>
                 <member type='way' ref='10' role=''/>
                 <member type='node' ref='2' role=''/>
               </relation>
               <relation id='21'>
                 <member type='relation' ref='20' role=''/>
               </relation>
               <relation id='22'>
                 <member type='relation' ref='23' role=''/>
               </relation>
               <relation id='23'>
                 <member type='relation' ref='22' role=''/>
               </relation>
             </osm>",
        );
        assert_eq!(
            member_state(&data, PrimitiveRef::Node(1)),
            MemberState::Present
        );
        assert_eq!(
            member_state(&data, PrimitiveRef::Node(99)),
            MemberState::Missing
        );
        assert_eq!(
            member_state(&data, PrimitiveRef::Way(10)),
            MemberState::Present
        );
        assert_eq!(
            member_state(&data, PrimitiveRef::Way(11)),
            MemberState::Incomplete,
            "a way with an absent node is incomplete"
        );
        assert_eq!(
            member_state(&data, PrimitiveRef::Way(12)),
            MemberState::Incomplete,
            "a way without nodes is incomplete"
        );
        assert_eq!(
            member_state(&data, PrimitiveRef::Relation(20)),
            MemberState::Present
        );
        assert_eq!(
            member_state(&data, PrimitiveRef::Relation(21)),
            MemberState::Present,
            "nested relations are checked recursively"
        );
        assert_eq!(
            member_state(&data, PrimitiveRef::Relation(22)),
            MemberState::Present,
            "a relation cycle terminates"
        );
        assert_eq!(
            member_state(&data, PrimitiveRef::Relation(404)),
            MemberState::Missing
        );
        assert_eq!(
            member_state(&data, PrimitiveRef::Node(-1)),
            MemberState::Present,
            "unsaved objects are never download targets"
        );
        assert_eq!(MemberState::Incomplete.label(), "incomplete");
        assert_eq!(MemberState::Present.label(), "");
    }

    #[test]
    fn toggling_rows_and_syncing_bounds() {
        let mut editor = RelationEditor::default();
        editor.open(1, &relation());
        editor.toggle(1);
        assert!(editor.is_selected(1));
        editor.toggle(1);
        assert!(!editor.is_selected(1));
        editor.selected = vec![0, 5];
        editor.sync(&relation());
        assert_eq!(editor.selected, vec![0]);
    }

    #[test]
    fn memberships_group_by_relation_and_keep_every_role() {
        let groups = ParentGroup::group([
            Membership {
                primitive: PrimitiveRef::Way(10),
                relation: 20,
                role: "outer".into(),
            },
            Membership {
                primitive: PrimitiveRef::Node(2),
                relation: 20,
                role: "label".into(),
            },
            Membership {
                primitive: PrimitiveRef::Node(2),
                relation: 5,
                role: "stop".into(),
            },
            Membership {
                primitive: PrimitiveRef::Way(10),
                relation: 20,
                role: "inner".into(),
            },
        ]);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].relation, 5, "relations ordered by id");
        assert_eq!(groups[0].roles(), ["stop"]);
        assert_eq!(groups[1].relation, 20);
        assert_eq!(groups[1].selected_count(), 3);
        // Members ordered by kind and id, roles kept per membership.
        assert_eq!(
            groups[1].members,
            [
                (PrimitiveRef::Node(2), "label".to_owned()),
                (PrimitiveRef::Way(10), "inner".to_owned()),
                (PrimitiveRef::Way(10), "outer".to_owned()),
            ]
        );
        assert_eq!(groups[1].roles(), ["inner", "label", "outer"]);
        assert!(ParentGroup::group([]).is_empty());
    }

    #[test]
    fn the_panel_add_flow_clears_its_drafts() {
        let mut panel = RelationsPanelState {
            add_open: true,
            add_filter: "park".into(),
            add_target: Some(20),
            add_role: "outer".into(),
            ..RelationsPanelState::default()
        };
        panel.close_add();
        assert!(!panel.add_open);
        assert!(panel.add_filter.is_empty());
        assert_eq!(panel.add_target, None);
        assert!(panel.add_role.is_empty());
    }
}
