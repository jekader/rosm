//! Port of `org.openstreetmap.josm.data.validation.tests.RelationChecker`: checks
//! relation members against the roles declared by tagging presets.

use std::collections::HashSet;
use std::sync::OnceLock;

use crate::osm::{DataSet, Relation, Tags};
use crate::validate::presets::{Preset, PresetIndex, Role, compile_search_expression};
use crate::validate::{Prim, Severity, TestError};

const TEST_NAME: &str = "Relation checker";
/// Error message used to group errors related to role problems.
pub const ROLE_VERIF_PROBLEM_MSG: &str = "Role verification problem";

pub const ROLE_UNKNOWN: i32 = 1701;
pub const ROLE_EMPTY: i32 = 1702;
pub const HIGH_COUNT: i32 = 1704;
pub const LOW_COUNT: i32 = 1705;
pub const ROLE_MISSING: i32 = 1706;
pub const RELATION_UNKNOWN: i32 = 1707;
pub const WRONG_ROLE: i32 = 1708;
pub const WRONG_TYPE: i32 = 1709;
pub const RELATION_LOOP: i32 = 1710;
pub const RELATION_EMPTY: i32 = 1711;

/// The tagging presets that declare `<roles>` (JOSM: `RelationChecker.relationpresets`).
fn relation_presets() -> &'static [Preset] {
    static PRESETS: OnceLock<Vec<Preset>> = OnceLock::new();
    PRESETS.get_or_init(|| {
        let index = PresetIndex::from_xml(include_str!(
            "../../../../resources/data/defaultpresets.xml"
        ));
        index
            .presets()
            .iter()
            .filter(|preset| preset.items.iter().any(|item| item.item_type == "roles"))
            .cloned()
            .collect()
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DisplayType {
    Node,
    Way,
    ClosedWay,
    Multipolygon,
    Relation,
}

impl DisplayType {
    fn name(self) -> &'static str {
        match self {
            DisplayType::Node => "node",
            DisplayType::Way => "way",
            DisplayType::ClosedWay => "closedway",
            DisplayType::Multipolygon => "multipolygon",
            DisplayType::Relation => "relation",
        }
    }
}

fn is_boundary(relation: &Relation) -> bool {
    relation.tags.get("type") == Some("boundary")
}

fn is_multipolygon(relation: &Relation) -> bool {
    relation.tags.get("type") == Some("multipolygon") || is_boundary(relation)
}

fn display_type(ds: &DataSet, member: &(String, i64, String)) -> Option<DisplayType> {
    match member.0.as_str() {
        "node" => ds.node(member.1).map(|_| DisplayType::Node),
        "way" => ds
            .way(member.1)
            .map(|way| if way.is_closed() { DisplayType::ClosedWay } else { DisplayType::Way }),
        "relation" => ds.relation(member.1).map(|relation| {
            if is_multipolygon(relation) && !is_boundary(relation) {
                DisplayType::Multipolygon
            } else {
                DisplayType::Relation
            }
        }),
        _ => None,
    }
}

/// `OsmPrimitive.isIncomplete()` for loaded data: a primitive exists but references
/// something that is not in the data set.
fn is_incomplete(ds: &DataSet, member: &(String, i64, String)) -> bool {
    match member.0.as_str() {
        "node" => ds.node(member.1).is_none(),
        "way" => match ds.way(member.1) {
            Some(way) => way.nodes.iter().any(|id| ds.node(*id).is_none()),
            None => true,
        },
        "relation" => match ds.relation(member.1) {
            Some(relation) => relation.members.iter().any(|child| {
                is_incomplete(
                    ds,
                    &(child.0.clone(), child.1, child.2.clone()),
                )
            }),
            None => true,
        },
        _ => true,
    }
}

/// `OsmPrimitive.isUsable()`: present (or new) and not deleted/incomplete.
fn is_usable(ds: &DataSet, member: &(String, i64, String)) -> bool {
    display_type(ds, member).is_some() && !is_incomplete(ds, member)
}

fn member_tags<'a>(ds: &'a DataSet, member: &(String, i64, String)) -> Option<&'a Tags> {
    match member.0.as_str() {
        "node" => ds.node(member.1).map(|node| &node.tags),
        "way" => ds.way(member.1).map(|way| &way.tags),
        "relation" => ds.relation(member.1).map(|relation| &relation.tags),
        _ => None,
    }
}

fn member_prim(member: &(String, i64, String)) -> Prim {
    match member.0.as_str() {
        "way" => Prim::Way(member.1),
        "relation" => Prim::Relation(member.1),
        _ => Prim::Node(member.1),
    }
}

pub fn run(ds: &DataSet) -> Vec<TestError> {
    // The headless CLI does not load tagging presets, so the role checks have nothing to
    // check against; only the relation-type/empty/loop checks run (as in JOSM).
    // Both MultipolygonTest and TurnrestrictionTest are enabled in the validator, so the
    // relation checker skips those relations to avoid double reporting.
    let mut checker = Checker::new(ds, true, true);
    for relation in &ds.relations {
        checker.visit(relation);
    }
    checker.end_test();
    checker.errors
}

struct Checker<'a> {
    ds: &'a DataSet,
    presets: Vec<Preset>,
    ignore_multipolygons: bool,
    ignore_turnrestrictions: bool,
    loops: Vec<Vec<i64>>,
    errors: Vec<TestError>,
}

impl<'a> Checker<'a> {
    fn new(ds: &'a DataSet, ignore_multipolygons: bool, ignore_turnrestrictions: bool) -> Self {
        Checker {
            ds,
            presets: Vec::new(),
            ignore_multipolygons,
            ignore_turnrestrictions,
            loops: Vec::new(),
            errors: Vec::new(),
        }
    }

    fn with_presets(
        ds: &'a DataSet,
        presets: Vec<Preset>,
        ignore_multipolygons: bool,
        ignore_turnrestrictions: bool,
    ) -> Self {
        Checker {
            ds,
            presets,
            ignore_multipolygons,
            ignore_turnrestrictions,
            loops: Vec::new(),
            errors: Vec::new(),
        }
    }

    fn relationship_error(
        &self,
        severity: Severity,
        code: i32,
        description: String,
        primitives: Vec<Prim>,
    ) -> TestError {
        TestError {
            message: ROLE_VERIF_PROBLEM_MSG.to_string(),
            description: Some(description),
            code,
            fixable: false,
            fix: None,
            severity,
            test: TEST_NAME,
            primitives,
            highlighted: Vec::new(),
            highlighted_segments: Vec::new(),
        }
    }

    fn plain_error(&self, severity: Severity, code: i32, message: &str, primitives: Vec<Prim>) -> TestError {
        TestError {
            message: message.to_string(),
            description: None,
            code,
            fixable: false,
            fix: None,
            severity,
            test: TEST_NAME,
            primitives,
            highlighted: Vec::new(),
            highlighted_segments: Vec::new(),
        }
    }

    fn visit(&mut self, relation: &Relation) {
        let map = build_role_info_map(relation);
        if map.is_empty() {
            self.errors.push(self.plain_error(
                Severity::Error,
                RELATION_EMPTY,
                "Relation is empty",
                vec![Prim::Relation(relation.id)],
            ));
        }
        if self.ignore_multipolygons && is_multipolygon(relation) {
            return;
        }
        if self.ignore_turnrestrictions && relation.tags.get("type") == Some("restriction") {
            return;
        }
        let all_roles = self.build_all_roles(relation);
        if all_roles.is_empty()
            && relation.tags.get("type") == Some("route")
            && matches!(
                relation.tags.get("route"),
                Some(
                    "train"
                        | "subway"
                        | "monorail"
                        | "tram"
                        | "bus"
                        | "trolleybus"
                        | "aerialway"
                        | "ferry"
                )
            )
        {
            self.errors.push(self.plain_error(
                Severity::Warning,
                RELATION_UNKNOWN,
                "Route scheme is unspecified. Add public_transport:version (2=public_transport; 1=legacy)",
                vec![Prim::Relation(relation.id)],
            ));
        } else if relation.tags.contains_key("type") && all_roles.is_empty() {
            self.errors.push(self.plain_error(
                Severity::Other,
                RELATION_UNKNOWN,
                "Relation type is unknown",
                vec![Prim::Relation(relation.id)],
            ));
        }

        if !map.is_empty() && !all_roles.is_empty() {
            self.check_roles(relation, &all_roles, &map);
        }
        self.check_loop(relation.id, Vec::new());
    }

    /// `RelationChecker.buildAllRoles`: roles of every matching preset, keyed like a
    /// `LinkedHashMap` (first insertion order, later duplicates replace the preset name).
    fn build_all_roles(&self, relation: &Relation) -> Vec<(Role, String)> {
        let mut all: Vec<(Role, String)> = Vec::new();
        for preset in &self.presets {
            let matches = preset.matches(&relation.tags);
            let Some(roles) = preset
                .items
                .iter()
                .find(|item| item.item_type == "roles")
                .map(|item| &item.roles)
            else {
                continue;
            };
            if matches && !roles.is_empty() {
                // Role has no equals(): Java's LinkedHashMap keys are identities, so
                // equal-named roles from different presets all stay.
                for role in roles {
                    all.push((role.clone(), preset.name.clone()));
                }
            }
        }
        all
    }

    fn check_member_type(&self, role: &Role, member: &(String, i64, String)) -> bool {
        let Some(types) = &role.types else {
            return true;
        };
        match display_type(self.ds, member) {
            Some(DisplayType::Node) => types.iter().any(|t| t == "node"),
            Some(DisplayType::ClosedWay) => types.iter().any(|t| t == "closedway"),
            Some(DisplayType::Way) => types.iter().any(|t| t == "way"),
            Some(DisplayType::Multipolygon) => types.iter().any(|t| t == "multipolygon"),
            Some(DisplayType::Relation) => types.iter().any(|t| t == "relation"),
            None => false,
        }
    }

    /// `RelationChecker.checkMemberExpressionAndType`.
    fn check_member_expression_and_type(
        &mut self,
        all_roles: &[(Role, String)],
        member: &(String, i64, String),
        relation: &Relation,
    ) -> bool {
        let role_text = member.2.as_str();
        let mut name: Option<String> = None;
        let mut types: Vec<&'static str> = Vec::new();
        let mut possible_match_error: Option<TestError> = None;
        let usable = is_usable(self.ds, member);
        for (role, preset_name) in all_roles {
            if !role.is_role(role_text) {
                continue;
            }
            name = Some(preset_name.clone());
            if let Some(role_types) = &role.types {
                // Java's EnumSet iterates in enum order: node, way, relation, closedway,
                // multipolygon.
                for candidate in ["node", "way", "relation", "closedway", "multipolygon"] {
                    if role_types.iter().any(|t| t == candidate) && !types.contains(&candidate) {
                        types.push(candidate);
                    }
                }
            }
            if self.check_member_type(role, member) {
                if role.member_expression.is_none() {
                    return true;
                }
                if !usable {
                    return true;
                }
                let expression = role
                    .member_expression
                    .as_deref()
                    .and_then(compile_search_expression);
                let tags = member_tags(self.ds, member);
                let matched = match (&expression, tags) {
                    (Some(expression), Some(tags)) => expression.matches_tags(tags),
                    _ => false,
                };
                if matched {
                    return true;
                }
                let primitive = if usable {
                    member_prim(member)
                } else {
                    Prim::Relation(relation.id)
                };
                possible_match_error = Some(self.relationship_error(
                    Severity::Warning,
                    WRONG_ROLE,
                    format!(
                        "Role of relation member does not match template expression '{}' in preset {}",
                        role.member_expression.as_deref().unwrap_or(""),
                        name.as_deref().unwrap_or("")
                    ),
                    vec![primitive],
                ));
            } else if member.0 == "relation"
                && !usable
                && role.types.as_ref().is_some_and(|types| types.iter().any(|t| t == "multipolygon"))
            {
                // An incomplete relation cannot be checked for being a multipolygon.
                return true;
            }
        }
        if name.is_none() {
            return true;
        }
        if let Some(error) = possible_match_error {
            self.errors.push(error);
        } else {
            // The member at least failed at matching the type.
            let ignored = !usable
                && member.0 == "way"
                && !types.contains(&"way")
                && types.contains(&"closedway");
            if !ignored {
                let types_str = types.join("/");
                self.errors.push(self.relationship_error(
                    Severity::Warning,
                    WRONG_TYPE,
                    format!(
                        "Type '{}' of relation member with role '{}' does not match accepted types '{}' in preset {}",
                        member.0,
                        role_text,
                        types_str,
                        name.as_deref().unwrap_or("")
                    ),
                    vec![if usable {
                        member_prim(member)
                    } else {
                        Prim::Relation(relation.id)
                    }],
                ));
            }
        }
        false
    }

    /// `RelationChecker.checkRoles`.
    fn check_roles(
        &mut self,
        relation: &Relation,
        all_roles: &[(Role, String)],
        map: &[(String, i64)],
    ) {
        for member in &relation.members {
            self.check_member_expression_and_type(all_roles, member, relation);
        }
        for (role, _) in all_roles {
            let keyname = if role.key.is_empty() {
                "<empty>".to_string()
            } else {
                role.key.clone()
            };
            let count = map
                .iter()
                .find(|(key, _)| *key == role.key)
                .map(|(_, total)| *total)
                .unwrap_or(0);
            self.check_role_counts(relation, role, &keyname, count);
        }
        if relation.tags.get("type") == Some("network") && relation.tags.get("route") != Some("bicycle") {
            return;
        }
        for (key, _) in map {
            if all_roles.iter().any(|(role, _)| role.is_role(key)) {
                continue;
            }
            let mut templates: Vec<String> = Vec::new();
            for (role, _) in all_roles {
                let text = if role.key.is_empty() {
                    "<empty>".to_string()
                } else {
                    role.key.clone()
                };
                if !templates.contains(&text) {
                    templates.push(text);
                }
            }
            let templates = templates.join("/");
            let mut primitives = vec![Prim::Relation(relation.id)];
            for member in &relation.members {
                if member.2 == *key {
                    primitives.push(member_prim(member));
                }
            }
            if !key.is_empty() {
                self.errors.push(self.relationship_error(
                    Severity::Warning,
                    ROLE_UNKNOWN,
                    format!("Role '{key}' is not among expected values '{templates}'"),
                    primitives,
                ));
            } else {
                self.errors.push(self.relationship_error(
                    Severity::Warning,
                    ROLE_EMPTY,
                    format!("Empty role found when expecting one of '{templates}'"),
                    primitives,
                ));
            }
        }
    }

    fn check_role_counts(&mut self, relation: &Relation, role: &Role, keyname: &str, count: i64) {
        let valid = role.valid_count(count);
        if count == valid {
            return;
        }
        let primitive = vec![Prim::Relation(relation.id)];
        if count == 0 {
            self.errors.push(self.relationship_error(
                Severity::Warning,
                ROLE_MISSING,
                format!("Role '{keyname}' missing"),
                primitive,
            ));
        } else if valid > count {
            self.errors.push(self.relationship_error(
                Severity::Warning,
                LOW_COUNT,
                format!("Number of '{keyname}' roles too low ({count})"),
                primitive,
            ));
        } else {
            self.errors.push(self.relationship_error(
                Severity::Warning,
                HIGH_COUNT,
                format!("Number of '{keyname}' roles too high ({count})"),
                primitive,
            ));
        }
    }

    /// `RelationChecker.checkLoop` / `endTest`.
    fn check_loop(&mut self, parent: i64, mut path: Vec<i64>) {
        let path_set: HashSet<i64> = path.iter().copied().collect();
        if path_set.contains(&parent) {
            let mut index = 0;
            while index < self.loops.len() {
                let loop_set: HashSet<i64> = self.loops[index].iter().copied().collect();
                if loop_set.len() > path.len() && path.iter().all(|p| loop_set.contains(p)) {
                    self.loops.remove(index);
                    continue;
                } else if path.len() >= loop_set.len()
                    && loop_set.iter().all(|l| path_set.contains(l))
                {
                    return;
                }
                index += 1;
            }
            if path.first() == Some(&parent) {
                path.push(parent);
                self.loops.push(path);
            }
            return;
        }
        path.push(parent);
        let children: Vec<i64> = match self.ds.relation(parent) {
            Some(relation) => relation
                .members
                .iter()
                .filter(|member| member.0 == "relation")
                .map(|member| member.1)
                .collect(),
            None => Vec::new(),
        };
        for child in children {
            // Usable and complete: present in the data set.
            if self.ds.relation(child).is_some() {
                self.check_loop(child, path.clone());
            }
        }
    }

    fn end_test(&mut self) {
        for loop_ids in &self.loops {
            let mut primitives = Vec::new();
            for id in loop_ids {
                let primitive = Prim::Relation(*id);
                if !primitives.contains(&primitive) {
                    primitives.push(primitive);
                }
            }
            let message = if loop_ids.len() == 2 {
                "Relation contains itself as a member"
            } else {
                "Relations generate circular dependency of parent/child elements"
            };
            self.errors.push(self.plain_error(
                Severity::Error,
                RELATION_LOOP,
                message,
                primitives,
            ));
        }
        self.loops.clear();
    }
}

/// `RelationChecker.buildRoleInfoMap`: role -> member count, first-seen order.
fn build_role_info_map(relation: &Relation) -> Vec<(String, i64)> {
    let mut map: Vec<(String, i64)> = Vec::new();
    for member in &relation.members {
        match map.iter_mut().find(|(role, _)| *role == member.2) {
            Some((_, total)) => *total += 1,
            None => map.push((member.2.clone(), 1)),
        }
    }
    map
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::osm::{Node, Way};

    fn add_node(ds: &mut DataSet, id: i64) {
        ds.nodes.push(Node {
            id,
            lon: 0.0,
            lat: 0.0,
            tags: Tags::new(),
        });
    }

    fn add_way(ds: &mut DataSet, id: i64, nodes: Vec<i64>, tags: Tags) {
        ds.ways.push(Way { id, nodes, tags });
    }

    fn add_relation(ds: &mut DataSet, id: i64, tags: Tags, members: Vec<(String, i64, String)>) {
        ds.relations.push(Relation { id, members, tags });
    }

    fn relation_with(tags: &[(&str, &str)]) -> Relation {
        let mut map = Tags::new();
        for (key, value) in tags {
            map.put(*key, *value);
        }
        Relation {
            id: 100,
            members: Vec::new(),
            tags: map,
        }
    }

    fn tagged(tags: &[(&str, &str)]) -> Tags {
        let mut map = Tags::new();
        for (key, value) in tags {
            map.put(*key, *value);
        }
        map
    }

    fn check(ds: &DataSet, relation: &Relation) -> Vec<TestError> {
        // The JUnit environment does not enable the other tests' double-reporting guards.
        let mut checker = Checker::with_presets(ds, relation_presets().to_vec(), false, false);
        checker.visit(relation);
        checker.end_test();
        checker.errors
    }

    fn empty_way(ds: &mut DataSet, id: i64) {
        add_way(ds, id, Vec::new(), Tags::new());
    }

    #[test]
    fn unknown_type() {
        let mut ds = DataSet::default();
        empty_way(&mut ds, 1);
        let mut relation = relation_with(&[("type", "foobar")]);
        relation.members.push(("way".into(), 1, String::new()));
        let errors = check(&ds, &relation);
        assert!(!errors.is_empty());
        assert_eq!(errors[0].message, "Relation type is unknown");
    }

    #[test]
    fn empty_relation() {
        let ds = DataSet::default();
        let relation = relation_with(&[("type", "multipolygon")]);
        let errors = check(&ds, &relation);
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].message, "Relation is empty");
    }

    #[test]
    fn normal_multipolygon() {
        let mut ds = DataSet::default();
        empty_way(&mut ds, 1);
        empty_way(&mut ds, 2);
        let mut relation = relation_with(&[("type", "multipolygon")]);
        relation.members.push(("way".into(), 1, "outer".into()));
        relation.members.push(("way".into(), 2, "inner".into()));
        assert!(check(&ds, &relation).is_empty());
    }

    #[test]
    fn unknown_outer2_role() {
        let mut ds = DataSet::default();
        empty_way(&mut ds, 1);
        empty_way(&mut ds, 2);
        let mut relation = relation_with(&[("type", "multipolygon")]);
        relation.members.push(("way".into(), 1, "outer".into()));
        relation.members.push(("way".into(), 2, "outer2".into()));
        let errors = check(&ds, &relation);
        assert_eq!(errors.len(), 1);
        assert_eq!(
            errors[0].description.as_deref(),
            Some("Role 'outer2' is not among expected values 'outer/inner'")
        );
    }

    #[test]
    fn restriction_missing_via() {
        let mut ds = DataSet::default();
        empty_way(&mut ds, 1);
        empty_way(&mut ds, 2);
        let mut relation = relation_with(&[("type", "restriction")]);
        relation.members.push(("way".into(), 1, "from".into()));
        relation.members.push(("way".into(), 2, "to".into()));
        let errors = check(&ds, &relation);
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].description.as_deref(), Some("Role 'via' missing"));
    }

    #[test]
    fn restriction_via_relation_type_mismatch() {
        let mut ds = DataSet::default();
        empty_way(&mut ds, 1);
        empty_way(&mut ds, 2);
        add_relation(&mut ds, 50, Tags::new(), Vec::new());
        let mut relation = relation_with(&[("type", "restriction")]);
        relation.members.push(("way".into(), 1, "from".into()));
        relation.members.push(("way".into(), 2, "to".into()));
        relation.members.push(("relation".into(), 50, "via".into()));
        let errors = check(&ds, &relation);
        assert_eq!(errors.len(), 1);
        assert_eq!(
            errors[0].description.as_deref(),
            Some("Type 'relation' of relation member with role 'via' does not match accepted types 'node/way' in preset Turn Restriction")
        );
    }

    #[test]
    fn restriction_two_from() {
        let mut ds = DataSet::default();
        empty_way(&mut ds, 1);
        empty_way(&mut ds, 2);
        empty_way(&mut ds, 3);
        empty_way(&mut ds, 4);
        let mut relation = relation_with(&[("type", "restriction")]);
        relation.members.push(("way".into(), 1, "from".into()));
        relation.members.push(("way".into(), 2, "from".into()));
        relation.members.push(("way".into(), 3, "to".into()));
        relation.members.push(("way".into(), 4, "via".into()));
        let errors = check(&ds, &relation);
        assert_eq!(errors.len(), 1);
        assert_eq!(
            errors[0].description.as_deref(),
            Some("Number of 'from' roles too high (2)")
        );
    }

    #[test]
    fn restriction_empty_role() {
        let mut ds = DataSet::default();
        empty_way(&mut ds, 1);
        empty_way(&mut ds, 2);
        empty_way(&mut ds, 3);
        empty_way(&mut ds, 4);
        let mut relation = relation_with(&[("type", "restriction")]);
        relation.members.push(("way".into(), 1, "from".into()));
        relation.members.push(("way".into(), 2, "to".into()));
        relation.members.push(("way".into(), 3, "via".into()));
        relation.members.push(("way".into(), 4, String::new()));
        let errors = check(&ds, &relation);
        assert_eq!(errors.len(), 1);
        assert!(
            errors[0]
                .description
                .as_deref()
                .unwrap()
                .starts_with("Empty role found when expecting one of")
        );
    }

    #[test]
    fn power_circuit_member_expression() {
        let mut ds = DataSet::default();
        empty_way(&mut ds, 1);
        let mut relation = relation_with(&[("type", "power"), ("power", "circuit")]);
        relation.members.push(("way".into(), 1, String::new()));
        let errors = check(&ds, &relation);
        assert_eq!(errors.len(), 3, "{errors:?}");
        assert_eq!(
            errors[0].description.as_deref(),
            Some("Role 'substation' missing")
        );
        assert_eq!(
            errors[1].description.as_deref(),
            Some("Role 'section' missing")
        );
        assert_eq!(
            errors[2].description.as_deref(),
            Some("Empty role found when expecting one of 'substation/section/tap'")
        );
    }

    #[test]
    fn building_member_expression() {
        let mut ds = DataSet::default();
        for id in 0..5 {
            add_node(&mut ds, id);
        }
        // The outline is closed but references a missing node, so it is incomplete and
        // its member expression is not checked (like JOSM's new Way in the Java test).
        add_way(&mut ds, 10, vec![0, 1, 2, 3, 99, 0], Tags::new());
        add_way(&mut ds, 11, vec![0, 1, 2, 0], tagged(&[("building:part", "yes")]));
        add_relation(&mut ds, 50, Tags::new(), Vec::new());
        let mut relation = relation_with(&[("type", "building")]);
        relation.members.push(("way".into(), 10, "outline".into()));
        relation.members.push(("way".into(), 11, "part".into()));
        relation.members.push(("relation".into(), 50, "level_-12".into()));
        let errors = check(&ds, &relation);
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert_eq!(
            errors[0].description.as_deref(),
            Some("Role 'level_-12' is not among expected values 'outline/part/ridge/edge'")
        );
    }

    #[test]
    fn hiking_route_members() {
        let mut ds = DataSet::default();
        add_way(&mut ds, 1, Vec::new(), tagged(&[("highway", "path")]));
        add_way(&mut ds, 2, Vec::new(), tagged(&[("highway", "path")]));
        add_node(&mut ds, 3);
        let mut relation = relation_with(&[("type", "route"), ("route", "hiking")]);
        relation.members.push(("way".into(), 1, String::new()));
        relation.members.push(("way".into(), 2, "route".into()));
        relation.members.push(("node".into(), 3, "guidepost".into()));
        let errors = check(&ds, &relation);
        assert_eq!(errors.len(), 2, "{errors:?}");
        assert_eq!(
            errors[0].description.as_deref(),
            Some("Role of relation member does not match template expression 'information=guidepost' in preset Hiking Route")
        );
        assert_eq!(
            errors[1].description.as_deref(),
            Some("Role 'route' is not among expected values '<empty>/alternative/approach/excursion/connection/guidepost'")
        );
    }

    #[test]
    fn route_member_expression() {
        let mut ds = DataSet::default();
        add_way(&mut ds, 1, Vec::new(), tagged(&[("railway", "tram")]));
        ds.nodes.push(Node {
            id: 2,
            lon: 0.0,
            lat: 0.0,
            tags: tagged(&[
                ("public_transport", "stop_position"),
                ("tram", "yes"),
            ]),
        });
        ds.nodes.push(Node {
            id: 3,
            lon: 0.0,
            lat: 0.0,
            tags: tagged(&[("public_transport", "platform"), ("tram", "yes")]),
        });
        let mut relation = relation_with(&[
            ("type", "route"),
            ("route", "tram"),
            ("public_transport:version", "2"),
        ]);
        relation.members.push(("way".into(), 1, String::new()));
        relation
            .members
            .push(("node".into(), 2, "stop".into()));
        relation
            .members
            .push(("node".into(), 3, "platform".into()));
        assert!(check(&ds, &relation).is_empty());
    }
}
