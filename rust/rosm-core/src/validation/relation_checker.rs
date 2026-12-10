//! Part of `org.openstreetmap.josm.data.validation.tests.RelationChecker`.
//!
//! Checks empty relations, circular relation dependencies (with the fix for a
//! relation that contains itself) and the member roles against the minimal
//! relation preset catalog in [`crate::preset`]: unknown or empty roles,
//! missing or too many members of a role, and members whose type or tags do
//! not fit the role.

use std::collections::BTreeMap;

use crate::model::{DataSet, Relation, Tags};
use crate::preset::{self, PresetType, RoleDef};

use super::{Fix, Primitive, Severity, ValidationError};

const TEST_NAME: &str = "Relation checker";

pub(super) fn run(data: &DataSet) -> Vec<ValidationError> {
    let mut errors = Vec::new();
    for relation in data.relations.values().filter(|relation| !relation.deleted) {
        if relation.members.is_empty() {
            errors.push(ValidationError::new(
                TEST_NAME,
                "Relation is empty",
                None,
                Severity::Error,
                vec![Primitive::Relation(relation.id)],
            ));
        }
        check_roles(data, relation, &mut errors);
    }
    errors.extend(loops(data));
    errors
}

/// The role definitions of every preset matching the relation's tags, without
/// duplicates (several presets often define the same role).
fn all_roles(relation: &Relation) -> Vec<&'static RoleDef> {
    let mut roles: Vec<&'static RoleDef> = Vec::new();
    for preset in preset::matching_relation_presets(&relation.tags) {
        for role in preset.roles {
            if !roles.iter().any(|existing| same_role(existing, role)) {
                roles.push(role);
            }
        }
    }
    roles
}

fn same_role(a: &RoleDef, b: &RoleDef) -> bool {
    a.key == b.key
        && a.types == b.types
        && a.required == b.required
        && a.count == b.count
        && a.member_expression == b.member_expression
}

/// JOSM skips multipolygons (the Multipolygon test covers them) and turn
/// restrictions (the turn restriction test does).
fn handled_elsewhere(relation: &Relation) -> bool {
    relation.tags.get("type") == Some("multipolygon")
        || relation.tags.get("type") == Some("restriction")
}

fn check_roles(data: &DataSet, relation: &Relation, errors: &mut Vec<ValidationError>) {
    if handled_elsewhere(relation) {
        return;
    }
    let mut counts: BTreeMap<String, u32> = BTreeMap::new();
    for member in &relation.members {
        *counts.entry(member.role.clone()).or_default() += 1;
    }
    let roles = all_roles(relation);
    if roles.is_empty() {
        if relation.tags.get("type") == Some("route")
            && matches!(
                relation.tags.get("route").unwrap_or_default(),
                "train"
                    | "subway"
                    | "monorail"
                    | "tram"
                    | "bus"
                    | "trolleybus"
                    | "aerialway"
                    | "ferry"
            )
        {
            errors.push(ValidationError::new(
                TEST_NAME,
                "Route scheme is unspecified. Add public_transport:version (2=public_transport; 1=legacy)",
                None,
                Severity::Warning,
                vec![Primitive::Relation(relation.id)],
            ));
        } else if relation.tags.get("type").is_some() {
            // JOSM: a relation with a `type` no preset knows.
            errors.push(ValidationError::new(
                TEST_NAME,
                "Relation type is unknown",
                None,
                Severity::Other,
                vec![Primitive::Relation(relation.id)],
            ));
        }
        return;
    }
    if relation.members.is_empty() {
        return;
    }
    let preset_name = preset::matching_relation_presets(&relation.tags)
        .first()
        .map(|preset| preset.name)
        .unwrap_or("relation");
    for member in &relation.members {
        check_member(data, &roles, member, relation.id, preset_name, errors);
    }
    for role in &roles {
        let keyname = if role.key.is_empty() {
            "<empty>".to_owned()
        } else {
            role.key.to_owned()
        };
        let count = counts.get(role.key).copied().unwrap_or(0);
        let valid = role.valid_count(count);
        if count == valid {
            continue;
        }
        let message = if count == 0 {
            format!("Role '{keyname}' missing")
        } else if valid > count {
            format!("Number of '{keyname}' roles too low ({count})")
        } else {
            format!("Number of '{keyname}' roles too high ({count})")
        };
        errors.push(ValidationError::new(
            TEST_NAME,
            message,
            None,
            Severity::Warning,
            vec![Primitive::Relation(relation.id)],
        ));
    }
    // JOSM does not check unwanted members of a network relation unless it is
    // a bicycle network.
    if relation.tags.get("type") == Some("network") && relation.tags.get("route") != Some("bicycle")
    {
        return;
    }
    for role in counts.keys() {
        if roles.iter().any(|definition| definition.is_role(role)) {
            continue;
        }
        let templates = {
            let mut keys: Vec<String> = roles
                .iter()
                .map(|definition| {
                    if definition.key.is_empty() {
                        "<empty>".to_owned()
                    } else {
                        definition.key.to_owned()
                    }
                })
                .collect();
            keys.dedup();
            keys.join("/")
        };
        let mut primitives = vec![Primitive::Relation(relation.id)];
        for member in &relation.members {
            if &member.role != role {
                continue;
            }
            let primitive = match member.kind.as_str() {
                "node" => Primitive::Node(member.id),
                "way" => Primitive::Way(member.id),
                "relation" => Primitive::Relation(member.id),
                _ => continue,
            };
            if !primitives.contains(&primitive) {
                primitives.push(primitive);
            }
        }
        let message = if role.is_empty() {
            format!("Empty role found when expecting one of '{templates}'")
        } else {
            format!("Role '{role}' is not among expected values '{templates}'")
        };
        errors.push(ValidationError::new(
            TEST_NAME,
            message,
            None,
            Severity::Warning,
            primitives,
        ));
    }
}

/// The JOSM `TaggingPresetType` of a member (a relation multipolygon counts as
/// multipolygon, a closed way as closedway).
fn member_type(data: &DataSet, member: &crate::model::Member) -> PresetType {
    match member.kind.as_str() {
        "node" => PresetType::Node,
        "way" => match data.way(member.id) {
            Some(way) if way.is_closed() => PresetType::ClosedWay,
            _ => PresetType::Way,
        },
        "relation" => match data.relation(member.id) {
            Some(relation) if relation.tags.get("type") == Some("multipolygon") => {
                PresetType::Multipolygon
            }
            _ => PresetType::Relation,
        },
        _ => PresetType::Relation,
    }
}

/// The tags of a member, when it is in the data set.
fn member_tags(data: &DataSet, member: &crate::model::Member) -> Option<Tags> {
    match member.kind.as_str() {
        "node" => data.node(member.id).map(|node| node.tags.clone()),
        "way" => data.way(member.id).map(|way| way.tags.clone()),
        "relation" => data
            .relation(member.id)
            .map(|relation| relation.tags.clone()),
        _ => None,
    }
}

/// JOSM `OsmPrimitive.isUsable()`: in the data set and not deleted. The
/// wrong-type and wrong-expression errors then point at the member when it is
/// usable, else at the relation that contains it.
fn member_usable(data: &DataSet, member: &crate::model::Member) -> bool {
    match member.kind.as_str() {
        "node" => data.node(member.id).is_some_and(|node| !node.deleted),
        "way" => data.way(member.id).is_some_and(|way| !way.deleted),
        "relation" => data
            .relation(member.id)
            .is_some_and(|relation| !relation.deleted),
        _ => false,
    }
}

fn check_member(
    data: &DataSet,
    roles: &[&RoleDef],
    member: &crate::model::Member,
    relation_id: i64,
    preset_name: &str,
    errors: &mut Vec<ValidationError>,
) {
    let kind = member_type(data, member);
    let tags = member_tags(data, member);
    let primitive = if member_usable(data, member) {
        primitive_of(member)
    } else {
        Primitive::Relation(relation_id)
    };
    let mut name: Option<&str> = None;
    let mut accepted_types: Vec<PresetType> = Vec::new();
    let mut possible_match_error: Option<ValidationError> = None;
    for role in roles {
        if !role.is_role(&member.role) {
            continue;
        }
        name = Some(role.key);
        accepted_types.extend_from_slice(role.types);
        if role.types.is_empty() || role.types.contains(&kind) {
            match role.member_expression {
                None => return,
                Some(expression) => {
                    let matched = tags
                        .as_ref()
                        .is_none_or(|tags| matches_member_expression(expression, tags));
                    if matched {
                        return;
                    }
                    possible_match_error = Some(ValidationError::new(
                        TEST_NAME,
                        format!(
                            "Role of relation member does not match template expression '{expression}' in preset {preset_name}"
                        ),
                        None,
                        Severity::Warning,
                        vec![primitive],
                    ));
                }
            }
        }
    }
    if name.is_none() {
        // The role is unknown; that is reported once per role, not per member.
        return;
    }
    if let Some(error) = possible_match_error {
        errors.push(error);
        return;
    }
    accepted_types.dedup();
    let mut unique_types: Vec<PresetType> = Vec::new();
    for kind in accepted_types {
        if !unique_types.contains(&kind) {
            unique_types.push(kind);
        }
    }
    let types = unique_types
        .iter()
        .map(|kind| kind.label())
        .collect::<Vec<_>>()
        .join("/");
    // An incomplete way that is expected to be closed cannot be judged.
    let ignored = member.kind == "way"
        && data.way(member.id).is_none()
        && !unique_types.contains(&PresetType::Way)
        && unique_types.contains(&PresetType::ClosedWay);
    // Likewise an incomplete relation member could be a multipolygon when the
    // role accepts multipolygons (JOSM #17010 related skip).
    let ignored = ignored
        || (member.kind == "relation"
            && data.relations.get(&member.id).is_none()
            && unique_types.contains(&PresetType::Multipolygon));
    if ignored {
        return;
    }
    errors.push(ValidationError::new(
        TEST_NAME,
        format!(
            "Type '{}' of relation member with role '{}' does not match accepted types '{}' in preset {}",
            member.kind, member.role, types, preset_name
        ),
        None,
        Severity::Warning,
        vec![primitive],
    ));
}

fn primitive_of(member: &crate::model::Member) -> Primitive {
    match member.kind.as_str() {
        "node" => Primitive::Node(member.id),
        "way" => Primitive::Way(member.id),
        _ => Primitive::Relation(member.id),
    }
}

// ---------------------------------------------------------------------------
// Member expressions
// ---------------------------------------------------------------------------

/// Matches the subset of JOSM search expressions used by the preset roles:
/// `key=value`, bare `key`, `|` alternatives, `OR`/`AND` and parentheses
/// (whitespace is an implicit AND). Keys and values are matched as
/// case-sensitive substrings, like JOSM's regex member expressions.
pub fn matches_member_expression(expression: &str, tags: &Tags) -> bool {
    let tokens = match tokenize_expression(expression) {
        Ok(tokens) => tokens,
        Err(()) => return false,
    };
    let mut parser = ExpressionParser { tokens, pos: 0 };
    match parser.parse_or() {
        Some(expr) if parser.pos == parser.tokens.len() => expr.matches(tags),
        _ => false,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Token {
    Word(String),
    Eq,
    Pipe,
    Left,
    Right,
    Or,
    And,
}

fn tokenize_expression(text: &str) -> Result<Vec<Token>, ()> {
    let chars: Vec<char> = text.chars().collect();
    let mut tokens = Vec::new();
    let mut index = 0;
    while index < chars.len() {
        let c = chars[index];
        if c.is_whitespace() {
            index += 1;
            continue;
        }
        match c {
            '=' => {
                tokens.push(Token::Eq);
                index += 1;
            }
            '|' => {
                tokens.push(Token::Pipe);
                index += 1;
            }
            '(' => {
                tokens.push(Token::Left);
                index += 1;
            }
            ')' => {
                tokens.push(Token::Right);
                index += 1;
            }
            '"' => {
                index += 1;
                let mut word = String::new();
                while index < chars.len() && chars[index] != '"' {
                    word.push(chars[index]);
                    index += 1;
                }
                if index == chars.len() {
                    return Err(());
                }
                index += 1;
                tokens.push(Token::Word(word));
            }
            _ => {
                let mut word = String::new();
                while index < chars.len()
                    && !chars[index].is_whitespace()
                    && !matches!(chars[index], '=' | '|' | '(' | ')')
                {
                    word.push(chars[index]);
                    index += 1;
                }
                if word.eq_ignore_ascii_case("or") {
                    tokens.push(Token::Or);
                } else if word.eq_ignore_ascii_case("and") {
                    tokens.push(Token::And);
                } else {
                    tokens.push(Token::Word(word));
                }
            }
        }
    }
    Ok(tokens)
}

#[derive(Clone, Debug)]
enum Expr {
    Term {
        keys: Vec<String>,
        values: Option<Vec<String>>,
    },
    And(Vec<Expr>),
    Or(Vec<Expr>),
}

impl Expr {
    fn matches(&self, tags: &Tags) -> bool {
        match self {
            Self::Term { keys, values } => tags.iter().any(|(key, value)| {
                let key_matches = keys.iter().any(|pattern| key.contains(pattern.as_str()));
                match values {
                    None => {
                        key_matches || keys.iter().any(|pattern| value.contains(pattern.as_str()))
                    }
                    Some(values) => {
                        key_matches
                            && values
                                .iter()
                                .any(|pattern| pattern == "*" || value == pattern)
                    }
                }
            }),
            Self::And(exprs) => exprs.iter().all(|expr| expr.matches(tags)),
            Self::Or(exprs) => exprs.iter().any(|expr| expr.matches(tags)),
        }
    }
}

struct ExpressionParser {
    tokens: Vec<Token>,
    pos: usize,
}

impl ExpressionParser {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.pos)
    }

    fn parse_or(&mut self) -> Option<Expr> {
        let mut exprs = vec![self.parse_and()?];
        // `|` is an OR between whole search terms: `highway|route=ferry` reads
        // as "has highway" OR "route=ferry" (JOSM SearchCompiler).
        while matches!(self.peek(), Some(Token::Or) | Some(Token::Pipe)) {
            self.pos += 1;
            exprs.push(self.parse_and()?);
        }
        Some(if exprs.len() == 1 {
            exprs.pop().unwrap()
        } else {
            Expr::Or(exprs)
        })
    }

    fn parse_and(&mut self) -> Option<Expr> {
        let mut exprs = vec![self.parse_atom()?];
        loop {
            match self.peek() {
                Some(Token::And) => {
                    self.pos += 1;
                    exprs.push(self.parse_atom()?);
                }
                Some(Token::Word(_)) | Some(Token::Left) => {
                    exprs.push(self.parse_atom()?);
                }
                _ => break,
            }
        }
        Some(if exprs.len() == 1 {
            exprs.pop().unwrap()
        } else {
            Expr::And(exprs)
        })
    }

    fn parse_atom(&mut self) -> Option<Expr> {
        if self.peek() == Some(&Token::Left) {
            self.pos += 1;
            let expr = self.parse_or()?;
            if self.peek() != Some(&Token::Right) {
                return None;
            }
            self.pos += 1;
            return Some(expr);
        }
        self.parse_term()
    }

    fn parse_term(&mut self) -> Option<Expr> {
        let keys = self.parse_alternatives()?;
        let values = if self.peek() == Some(&Token::Eq) {
            self.pos += 1;
            Some(self.parse_alternatives()?)
        } else {
            None
        };
        Some(Expr::Term { keys, values })
    }

    fn parse_alternatives(&mut self) -> Option<Vec<String>> {
        // A single search word. `|` is handled as OR between terms in
        // `parse_or`, not as an alternative inside one term.
        match self.peek() {
            Some(Token::Word(word)) => {
                let word = word.clone();
                self.pos += 1;
                Some(vec![word])
            }
            _ => None,
        }
    }
}

fn loops(data: &DataSet) -> Vec<ValidationError> {
    let mut found: Vec<Vec<i64>> = Vec::new();
    for relation in data.relations.values().filter(|relation| !relation.deleted) {
        find_loops(data, relation.id, &mut Vec::new(), &mut found);
    }
    // JOSM keeps the smallest loop for each dependency.
    found.sort_by_key(|loop_ids| loop_ids.len());
    let mut kept: Vec<Vec<i64>> = Vec::new();
    for loop_ids in found {
        let set: std::collections::BTreeSet<i64> = loop_ids.iter().copied().collect();
        if kept
            .iter()
            .any(|other| other.iter().all(|id| set.contains(id)))
        {
            continue;
        }
        kept.push(loop_ids);
    }
    kept.into_iter()
        .map(|loop_ids| {
            let message = if loop_ids.len() == 1 {
                "Relation contains itself as a member"
            } else {
                "Relations generate circular dependency of parent/child elements"
            };
            let mut error = ValidationError::new(
                TEST_NAME,
                message,
                None,
                Severity::Error,
                loop_ids.iter().copied().map(Primitive::Relation).collect(),
            );
            if loop_ids.len() == 1 {
                error.fixes.push(Fix::RemoveRelationMembers {
                    relation: loop_ids[0],
                    members: vec![Primitive::Relation(loop_ids[0])],
                });
            }
            error
        })
        .collect()
}

fn find_loops(data: &DataSet, parent: i64, path: &mut Vec<i64>, found: &mut Vec<Vec<i64>>) {
    if path.contains(&parent) {
        if path.first() == Some(&parent) {
            let mut ids = path.clone();
            ids.sort_unstable();
            ids.dedup();
            found.push(ids);
        }
        return;
    }
    path.push(parent);
    if let Some(relation) = data.relation(parent) {
        for member in &relation.members {
            if member.kind == "relation"
                && data
                    .relation(member.id)
                    .is_some_and(|relation| !relation.deleted)
            {
                find_loops(data, member.id, path, found);
            }
        }
    }
    path.pop();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn relation_errors(xml: &str) -> Vec<ValidationError> {
        let data = crate::xml::parse_str(xml);
        run(&data)
            .into_iter()
            .filter(|error| error.message != "Relation is empty")
            .collect()
    }

    #[test]
    fn flags_an_empty_relation() {
        let data = crate::xml::parse_str(
            "<osm version='0.6'><relation id='1'><tag k='type' v='route'/></relation></osm>",
        );
        let errors = run(&data);
        // JOSM also reports the unknown relation type: an empty relation keeps
        // its `type` tag, but no preset supplies roles for it.
        assert_eq!(errors.len(), 2, "{errors:?}");
        assert_eq!(errors[0].message, "Relation is empty");
        assert_eq!(errors[0].severity, Severity::Error);
        assert_eq!(errors[1].message, "Relation type is unknown");
        assert_eq!(errors[1].severity, Severity::Other);
    }

    #[test]
    fn a_relation_type_no_preset_knows_is_other() {
        let data = crate::xml::parse_str(
            "<osm version='0.6'>
               <relation id='1'>
                 <tag k='type' v='no_such_relation_type'/>
                 <member type='way' ref='10' role=''/>
               </relation>
             </osm>",
        );
        let errors = run(&data);
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert_eq!(errors[0].message, "Relation type is unknown");
        assert_eq!(errors[0].severity, Severity::Other);
    }

    #[test]
    fn the_extended_route_presets_check_their_roles() {
        // `route=bicycle` gets the JOSM route segment roles; a `main` role is
        // not one of them and a relation member is not an accepted type.
        let data = crate::xml::parse_str(
            "<osm version='0.6'>
               <relation id='1'>
                 <tag k='type' v='route'/><tag k='route' v='bicycle'/>
                 <member type='way' ref='10' role=''/>
                 <member type='relation' ref='2' role='main'/>
               </relation>
               <relation id='2'><tag k='type' v='route'/><tag k='route' v='bicycle'/></relation>
             </osm>",
        );
        let errors = run(&data);
        let messages: Vec<&str> = errors.iter().map(|error| error.message.as_str()).collect();
        assert!(messages.iter().any(|message| message.contains("'main'")), "{errors:?}");
        let mut superroute = Tags::new();
        superroute.put("type", "superroute");
        assert!(
            preset::matching_relation_presets(&superroute)
                .iter()
                .any(|preset| preset.name == "Superroute")
        );
        let mut mtb = Tags::new();
        mtb.put("type", "route");
        mtb.put("route", "mtb");
        assert!(
            preset::matching_relation_presets(&mtb)
                .iter()
                .any(|preset| preset.name == "Mountain Biking Route")
        );
    }

    #[test]
    fn flags_a_two_relation_loop_once() {
        let data = crate::xml::parse_str(
            "<osm version='0.6'>
               <relation id='1'><member type='relation' ref='2' role=''/></relation>
               <relation id='2'><member type='relation' ref='1' role=''/></relation>
             </osm>",
        );
        let errors = run(&data);
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert_eq!(
            errors[0].primitives,
            vec![Primitive::Relation(1), Primitive::Relation(2)]
        );
        assert!(errors[0].fixes.is_empty());
    }

    #[test]
    fn a_self_member_is_fixable() {
        let data = crate::xml::parse_str(
            "<osm version='0.6'>
               <relation id='1'><member type='relation' ref='1' role=''/></relation>
             </osm>",
        );
        let errors = run(&data);
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].message, "Relation contains itself as a member");
        assert_eq!(
            errors[0].fixes,
            vec![Fix::RemoveRelationMembers {
                relation: 1,
                members: vec![Primitive::Relation(1)],
            }]
        );
    }

    #[test]
    fn an_unknown_member_role_is_reported_with_the_expected_templates() {
        let errors = relation_errors(
            "<osm version='0.6'>
               <way id='10'><nd ref='1'/><nd ref='2'/></way>
               <node id='1'/><node id='2'/>
               <relation id='1'>
                 <tag k='type' v='route_master'/>
                 <member type='way' ref='10' role='bogus'/>
               </relation>
             </osm>",
        );
        assert!(
            errors
                .iter()
                .any(|error| error.message.contains("Role 'bogus' is not among expected")),
            "{errors:?}"
        );
    }

    #[test]
    fn a_missing_required_role_is_reported() {
        let errors = relation_errors(
            "<osm version='0.6'>
               <relation id='2'><tag k='type' v='route'/></relation>
               <relation id='1'>
                 <tag k='type' v='route_master'/>
                 <member type='relation' ref='2' role='other'/>
               </relation>
             </osm>",
        );
        assert!(
            errors
                .iter()
                .any(|error| error.message == "Role '<empty>' missing"),
            "{errors:?}"
        );
    }

    #[test]
    fn a_member_type_that_the_role_does_not_accept_is_reported() {
        let errors = relation_errors(
            "<osm version='0.6'>
               <node id='1'/>
               <relation id='1'>
                 <tag k='type' v='route_master'/>
                 <member type='node' ref='1' role=''/>
               </relation>
             </osm>",
        );
        assert!(
            errors.iter().any(|error| error
                .message
                .contains("does not match accepted types 'relation'")),
            "{errors:?}"
        );
    }

    #[test]
    fn roles_with_a_count_limit_report_too_many_members() {
        let errors = relation_errors(
            "<osm version='0.6'>
               <node id='1'/><node id='2'/>
               <relation id='1'>
                 <tag k='type' v='boundary'/>
                 <member type='node' ref='1' role='admin_centre'/>
                 <member type='node' ref='2' role='admin_centre'/>
               </relation>
             </osm>",
        );
        assert!(
            errors
                .iter()
                .any(|error| error.message == "Number of 'admin_centre' roles too high (2)"),
            "{errors:?}"
        );
    }

    #[test]
    fn multipolygons_and_restrictions_are_left_to_their_own_tests() {
        let errors = relation_errors(
            "<osm version='0.6'>
               <node id='1'/>
               <relation id='1'>
                 <tag k='type' v='multipolygon'/>
                 <member type='node' ref='1' role='bogus'/>
               </relation>
               <relation id='2'>
                 <tag k='type' v='restriction'/>
                 <member type='node' ref='1' role='bogus'/>
               </relation>
             </osm>",
        );
        assert!(errors.is_empty(), "{errors:?}");
    }

    #[test]
    fn a_route_without_a_scheme_gets_the_public_transport_hint() {
        let errors = relation_errors(
            "<osm version='0.6'>
               <way id='10'><nd ref='1'/><nd ref='2'/></way>
               <node id='1'/><node id='2'/>
               <relation id='1'>
                 <tag k='type' v='route'/>
                 <tag k='route' v='bus'/>
                 <member type='way' ref='10' role=''/>
               </relation>
             </osm>",
        );
        // Without public_transport:version=2 no preset matches, so JOSM falls
        // back to the route-scheme hint.
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert_eq!(
            errors[0].message,
            "Route scheme is unspecified. Add public_transport:version (2=public_transport; 1=legacy)"
        );
    }

    #[test]
    fn member_expressions_match_the_preset_subset() {
        let mut tags = Tags::new();
        tags.put("highway", "residential");
        // `A|B=C` is "has A" OR "B=C", not "(A or B)=C".
        assert!(matches_member_expression("highway|route=ferry", &tags));
        let mut ferry = Tags::new();
        ferry.put("route", "ferry");
        assert!(matches_member_expression("highway|route=ferry", &ferry));
        assert!(!matches_member_expression(
            "highway|route=ferry",
            &Tags::new()
        ));
        assert!(matches_member_expression("highway", &tags));
        assert!(matches_member_expression(
            "power=line|power=cable|power=minor_line",
            &{
                let mut power = Tags::new();
                power.put("power", "cable");
                power
            }
        ));

        let mut platform = Tags::new();
        platform.put("public_transport", "platform");
        assert!(matches_member_expression(
            "public_transport=platform",
            &platform
        ));
        assert!(!matches_member_expression(
            "public_transport=stop_position (bus=yes OR tram=yes)",
            &platform
        ));
        platform.put("tram", "yes");
        assert!(matches_member_expression(
            "public_transport=platform (bus=yes OR tram=yes)",
            &platform
        ));

        let mut information = Tags::new();
        information.put("information", "guidepost");
        assert!(matches_member_expression(
            "information=guidepost",
            &information
        ));
        assert!(!matches_member_expression(
            "information=board",
            &information
        ));
        assert!(!matches_member_expression("", &information));
        assert!(!matches_member_expression("broken (", &information));
    }
}
