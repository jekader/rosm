//! JOSM-style search over a data set.
//!
//! This is the subset of JOSM's search syntax that the GUI search dialog needs:
//!
//! - `type:node`, `type:way`, `type:relation` (comma separated lists work too)
//! - `id:123`
//! - `key=value` exact tag value, `key!=value` different or missing
//! - `key~value` tag value contains `value`
//! - `key` has the key, `-key` / `!key` does not
//! - `selected`, `modified`, `untagged` and `all`
//! - `user:name`, `uid:123`
//! - `role:outer` (a relation member with that role)
//! - `and` (or whitespace), `or`, `-`/`!` negation and parentheses
//!
//! Deleted primitives never match. Matching is case sensitive for tag keys and
//! values, like JOSM; `type:`, `user:` and `role:` values are compared as given.

use crate::editor::Primitive;
use crate::model::{DataSet, Tags};

/// One primitive filter.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Term {
    All,
    Type(Vec<&'static str>),
    Id(i64),
    Tag { key: String, value: Option<String> },
    TagNot { key: String, value: Option<String> },
    TagContains { key: String, value: String },
    Selected,
    Modified,
    Untagged,
    User(String),
    Uid(i64),
    Role(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Expr {
    Term(Term),
    Not(Box<Expr>),
    And(Vec<Expr>),
    Or(Vec<Expr>),
}

/// A parsed search expression.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchQuery {
    expr: Expr,
}

impl SearchQuery {
    /// Parses JOSM-like search text. An empty query matches nothing.
    pub fn parse(text: &str) -> Result<Self, String> {
        let tokens = tokenize(text)?;
        if tokens.is_empty() {
            return Err("enter a search expression".to_owned());
        }
        let mut parser = Parser {
            tokens,
            pos: 0,
            depth: 0,
        };
        let expr = parser.parse_or()?;
        if parser.pos != parser.tokens.len() {
            return Err(format!("unexpected '{}'", parser.tokens[parser.pos]));
        }
        Ok(Self { expr })
    }

    /// Whether a primitive matches. `selected` is the current selection.
    pub fn matches(&self, data: &DataSet, primitive: Primitive, selected: &[Primitive]) -> bool {
        if !is_live(data, primitive) {
            return false;
        }
        match_primitive(&self.expr, data, primitive, selected)
    }

    /// Whether the expression matches a bare tag map, with no primitive
    /// context. This is JOSM's `Match.match(Tagged)`: tag terms evaluate
    /// normally while primitive-only terms (`type:`, `id:`, `selected`, ...)
    /// cannot match. Used for a preset's `match_expression`.
    pub fn matches_tags(&self, tags: &Tags) -> bool {
        match_tag_expr(&self.expr, tags)
    }

    /// Whether the expression matches a primitive described only by its type
    /// name (`node`, `way`, `relation`, ...), id and tags - no selection,
    /// metadata or relation membership. Used by preset name templates and
    /// template context switches.
    pub fn matches_view(&self, kind: &str, id: i64, tags: &Tags) -> bool {
        match_view_expr(&self.expr, kind, id, tags)
    }

    /// Every live primitive that matches, in node, way, relation order.
    pub fn select(&self, data: &DataSet, selected: &[Primitive]) -> Vec<Primitive> {
        let mut found = Vec::new();
        for node in data.nodes.values().filter(|node| !node.deleted) {
            let primitive = Primitive::Node(node.id);
            if self.matches(data, primitive, selected) {
                found.push(primitive);
            }
        }
        for way in data.ways.values().filter(|way| !way.deleted) {
            let primitive = Primitive::Way(way.id);
            if self.matches(data, primitive, selected) {
                found.push(primitive);
            }
        }
        for relation in data.relations.values().filter(|relation| !relation.deleted) {
            let primitive = Primitive::Relation(relation.id);
            if self.matches(data, primitive, selected) {
                found.push(primitive);
            }
        }
        found
    }
}

fn is_live(data: &DataSet, primitive: Primitive) -> bool {
    match primitive {
        Primitive::Node(id) => data.node(id).is_some_and(|node| !node.deleted),
        Primitive::Way(id) => data.way(id).is_some_and(|way| !way.deleted),
        Primitive::Relation(id) => data.relation(id).is_some_and(|relation| !relation.deleted),
    }
}

fn tags_of(data: &DataSet, primitive: Primitive) -> &Tags {
    static EMPTY: std::sync::OnceLock<Tags> = std::sync::OnceLock::new();
    match primitive {
        Primitive::Node(id) => data.node(id).map(|node| &node.tags),
        Primitive::Way(id) => data.way(id).map(|way| &way.tags),
        Primitive::Relation(id) => data.relation(id).map(|relation| &relation.tags),
    }
    .unwrap_or_else(|| EMPTY.get_or_init(Tags::new))
}

fn kind_of(primitive: Primitive) -> &'static str {
    match primitive {
        Primitive::Node(_) => "node",
        Primitive::Way(_) => "way",
        Primitive::Relation(_) => "relation",
    }
}

fn meta_of(data: &DataSet, primitive: Primitive) -> Option<(&str, Option<i64>, bool)> {
    match primitive {
        Primitive::Node(id) => data.node(id).map(|node| {
            (
                node.meta.user.as_deref().unwrap_or(""),
                node.meta.uid,
                node.modified,
            )
        }),
        Primitive::Way(id) => data.way(id).map(|way| {
            (
                way.meta.user.as_deref().unwrap_or(""),
                way.meta.uid,
                way.modified,
            )
        }),
        Primitive::Relation(id) => data.relation(id).map(|relation| {
            (
                relation.meta.user.as_deref().unwrap_or(""),
                relation.meta.uid,
                relation.modified,
            )
        }),
    }
}

fn match_primitive(
    expr: &Expr,
    data: &DataSet,
    primitive: Primitive,
    selected: &[Primitive],
) -> bool {
    match expr {
        Expr::Not(inner) => !match_primitive(inner, data, primitive, selected),
        Expr::And(items) => items
            .iter()
            .all(|item| match_primitive(item, data, primitive, selected)),
        Expr::Or(items) => items
            .iter()
            .any(|item| match_primitive(item, data, primitive, selected)),
        Expr::Term(term) => match term {
            Term::All => true,
            Term::Type(kinds) => kinds.contains(&kind_of(primitive)),
            Term::Id(id) => primitive.id() == *id,
            Term::Tag { key, value } => match value {
                Some(value) => tags_of(data, primitive).get(key) == Some(value.as_str()),
                None => tags_of(data, primitive).contains_key(key),
            },
            Term::TagNot { key, value } => match value {
                Some(value) => tags_of(data, primitive).get(key) != Some(value.as_str()),
                None => !tags_of(data, primitive).contains_key(key),
            },
            Term::TagContains { key, value } => tags_of(data, primitive)
                .get(key)
                .is_some_and(|actual| actual.contains(value.as_str())),
            Term::Selected => selected.contains(&primitive),
            Term::Modified => meta_of(data, primitive).is_some_and(|(_, _, modified)| modified),
            Term::Untagged => tags_of(data, primitive).is_empty(),
            Term::User(name) => {
                meta_of(data, primitive).is_some_and(|(user, _, _)| user == name.as_str())
            }
            Term::Uid(uid) => {
                meta_of(data, primitive).is_some_and(|(_, actual, _)| actual == Some(*uid))
            }
            Term::Role(role) => match primitive {
                Primitive::Relation(id) => data.relation(id).is_some_and(|relation| {
                    relation.members.iter().any(|member| member.role == *role)
                }),
                _ => false,
            },
        },
    }
}

/// Evaluates an expression against tags only. Primitive-only terms never
/// match, like JOSM's `Match.match(Tagged)` on a non-primitive `Tagged`.
fn match_tag_expr(expr: &Expr, tags: &Tags) -> bool {
    match expr {
        Expr::Not(inner) => !match_tag_expr(inner, tags),
        Expr::And(items) => items.iter().all(|item| match_tag_expr(item, tags)),
        Expr::Or(items) => items.iter().any(|item| match_tag_expr(item, tags)),
        Expr::Term(term) => match term {
            Term::All => true,
            Term::Tag { key, value } => match value {
                Some(value) => tags.get(key) == Some(value.as_str()),
                None => tags.contains_key(key),
            },
            Term::TagNot { key, value } => match value {
                Some(value) => tags.get(key) != Some(value.as_str()),
                None => !tags.contains_key(key),
            },
            Term::TagContains { key, value } => tags
                .get(key)
                .is_some_and(|actual| actual.contains(value.as_str())),
            Term::Untagged => tags.is_empty(),
            // No primitive context: type, id, selection, meta and role
            // conditions cannot match a bare tag map.
            Term::Type(_) | Term::Id(_) | Term::Selected | Term::Modified | Term::User(_)
            | Term::Uid(_) | Term::Role(_) => false,
        },
    }
}

/// Evaluates an expression against a primitive's type, id and tags. Selection,
/// metadata and membership terms have no view here and match nothing.
fn match_view_expr(expr: &Expr, kind: &str, id: i64, tags: &Tags) -> bool {
    match expr {
        Expr::Not(inner) => !match_view_expr(inner, kind, id, tags),
        Expr::And(items) => items
            .iter()
            .all(|item| match_view_expr(item, kind, id, tags)),
        Expr::Or(items) => items
            .iter()
            .any(|item| match_view_expr(item, kind, id, tags)),
        Expr::Term(term) => match term {
            Term::All => true,
            Term::Type(kinds) => kinds.contains(&kind),
            Term::Id(expected) => id == *expected,
            Term::Tag { key, value } => match value {
                Some(value) => tags.get(key) == Some(value.as_str()),
                None => tags.contains_key(key),
            },
            Term::TagNot { key, value } => match value {
                Some(value) => tags.get(key) != Some(value.as_str()),
                None => !tags.contains_key(key),
            },
            Term::TagContains { key, value } => tags
                .get(key)
                .is_some_and(|actual| actual.contains(value.as_str())),
            Term::Untagged => tags.is_empty(),
            Term::Selected | Term::Modified | Term::User(_) | Term::Uid(_) | Term::Role(_) => false,
        },
    }
}

/// Splits the text into words, parentheses and the `or`/`and` keywords.
fn tokenize(text: &str) -> Result<Vec<String>, String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut depth = 0usize;
    let mut quote: Option<char> = None;
    for ch in text.chars() {
        if let Some(q) = quote {
            if ch == q {
                quote = None;
            } else {
                current.push(ch);
            }
            continue;
        }
        match ch {
            '"' | '\'' => quote = Some(ch),
            '(' | ')' => {
                if !current.is_empty() {
                    tokens.push(std::mem::take(&mut current));
                }
                if ch == '(' {
                    depth += 1;
                } else if depth == 0 {
                    return Err("unbalanced ')'".to_owned());
                } else {
                    depth -= 1;
                }
                tokens.push(ch.to_string());
            }
            ch if ch.is_whitespace() => {
                if !current.is_empty() {
                    tokens.push(std::mem::take(&mut current));
                }
            }
            // JOSM's tokenizer spells OR as the word `or` or as `|`; `&` is
            // an ignored AND separator.
            '|' => {
                if !current.is_empty() {
                    tokens.push(std::mem::take(&mut current));
                }
                tokens.push("or".to_owned());
            }
            '&' => {
                if !current.is_empty() {
                    tokens.push(std::mem::take(&mut current));
                }
            }
            _ => current.push(ch),
        }
    }
    if quote.is_some() {
        return Err("unterminated quote".to_owned());
    }
    if depth != 0 {
        return Err("unbalanced '('".to_owned());
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    Ok(tokens)
}

struct Parser {
    tokens: Vec<String>,
    pos: usize,
    /// Nesting depth of the expression being parsed, bounded by
    /// [`MAX_SEARCH_DEPTH`] so a hostile query cannot overflow the stack.
    depth: usize,
}

/// How deeply parentheses and negations may nest in a search expression.
const MAX_SEARCH_DEPTH: usize = 64;

impl Parser {
    fn peek(&self) -> Option<&str> {
        self.tokens.get(self.pos).map(String::as_str)
    }

    fn next(&mut self) -> Option<String> {
        let token = self.tokens.get(self.pos).cloned();
        if token.is_some() {
            self.pos += 1;
        }
        token
    }

    fn parse_or(&mut self) -> Result<Expr, String> {
        let mut items = vec![self.parse_and()?];
        while self.peek() == Some("or") {
            self.pos += 1;
            items.push(self.parse_and()?);
        }
        Ok(if items.len() == 1 {
            items.pop().expect("one item")
        } else {
            Expr::Or(items)
        })
    }

    fn parse_and(&mut self) -> Result<Expr, String> {
        let mut items = vec![self.parse_unary()?];
        loop {
            match self.peek() {
                None | Some(")") | Some("or") => break,
                Some("and") => {
                    self.pos += 1;
                }
                Some(_) => {}
            }
            items.push(self.parse_unary()?);
        }
        Ok(if items.len() == 1 {
            items.pop().expect("one item")
        } else {
            Expr::And(items)
        })
    }

    fn parse_unary(&mut self) -> Result<Expr, String> {
        if self.depth >= MAX_SEARCH_DEPTH {
            return Err("the search expression is nested too deeply".to_owned());
        }
        self.depth += 1;
        let result = self.parse_unary_inner();
        self.depth -= 1;
        result
    }

    fn parse_unary_inner(&mut self) -> Result<Expr, String> {
        match self.peek() {
            Some("-") | Some("!") => {
                self.pos += 1;
                Ok(Expr::Not(Box::new(self.parse_unary()?)))
            }
            Some("(") => {
                self.pos += 1;
                let inner = self.parse_or()?;
                if self.next().as_deref() != Some(")") {
                    return Err("expected ')'".to_owned());
                }
                Ok(inner)
            }
            Some(_) => {
                let token = self.next().expect("checked above");
                self.parse_term(&token)
            }
            None => Err("unexpected end of the search".to_owned()),
        }
    }

    fn parse_term(&mut self, token: &str) -> Result<Expr, String> {
        // A leading '-' inside a tag expression is a negation, e.g. `-highway`.
        // Strip them iteratively: a token of a million dashes must not recurse.
        let mut rest = token;
        let mut negations = 0usize;
        while let Some(stripped) = rest.strip_prefix('-') {
            if stripped.is_empty() {
                break;
            }
            negations += 1;
            rest = stripped;
            if negations > MAX_SEARCH_DEPTH {
                return Err("the search expression is nested too deeply".to_owned());
            }
        }
        let expr = self.parse_term_positive(rest)?;
        Ok((0..negations).fold(expr, |expr, _| Expr::Not(Box::new(expr))))
    }

    fn parse_term_positive(&mut self, token: &str) -> Result<Expr, String> {
        if token == "all" {
            return Ok(Expr::Term(Term::All));
        }
        if token == "selected" {
            return Ok(Expr::Term(Term::Selected));
        }
        if token == "modified" {
            return Ok(Expr::Term(Term::Modified));
        }
        if token == "untagged" {
            return Ok(Expr::Term(Term::Untagged));
        }
        if let Some((key, value)) = token.split_once("!=") {
            return Ok(Expr::Term(Term::TagNot {
                key: key.to_owned(),
                value: Some(value.to_owned()),
            }));
        }
        if let Some((key, value)) = token.split_once('=') {
            return Ok(Expr::Term(Term::Tag {
                key: key.to_owned(),
                value: Some(value.to_owned()),
            }));
        }
        if let Some((key, value)) = token.split_once('~') {
            return Ok(Expr::Term(Term::TagContains {
                key: key.to_owned(),
                value: value.to_owned(),
            }));
        }
        if let Some((key, value)) = token.split_once(':') {
            let key = key.to_ascii_lowercase();
            return match key.as_str() {
                "type" => {
                    let mut kinds = Vec::new();
                    for kind in value.split(',') {
                        match kind.trim().to_ascii_lowercase().as_str() {
                            "node" => kinds.push("node"),
                            "way" => kinds.push("way"),
                            "relation" => kinds.push("relation"),
                            other => {
                                return Err(format!(
                                    "unknown type '{other}' (node, way or relation)"
                                ));
                            }
                        }
                    }
                    Ok(Expr::Term(Term::Type(kinds)))
                }
                "id" => value
                    .parse()
                    .map(|id| Expr::Term(Term::Id(id)))
                    .map_err(|_| format!("'{value}' is not an id")),
                "user" => Ok(Expr::Term(Term::User(value.to_owned()))),
                "uid" => value
                    .parse()
                    .map(|uid| Expr::Term(Term::Uid(uid)))
                    .map_err(|_| format!("'{value}' is not a uid")),
                "role" => Ok(Expr::Term(Term::Role(value.to_owned()))),
                // `key:value` is JOSM's convenience form for a contains search.
                _ => Ok(Expr::Term(Term::TagContains {
                    key: key.to_owned(),
                    value: value.to_owned(),
                })),
            };
        }
        if let Some(rest) = token.strip_prefix('!') {
            return Ok(Expr::Term(Term::TagNot {
                key: rest.to_owned(),
                value: None,
            }));
        }
        Ok(Expr::Term(Term::Tag {
            key: token.to_owned(),
            value: None,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data() -> DataSet {
        crate::xml::parse_str(
            r#"<osm version='0.6'>
              <node id='1' lat='1' lon='2'><tag k='highway' v='crossing'/><tag k='name' v='A'/></node>
              <node id='2' lat='3' lon='4'><tag k='amenity' v='bench'/></node>
              <node id='3' lat='5' lon='6'/>
              <way id='10'><nd ref='1'/><nd ref='2'/></way>
              <way id='11'><nd ref='2'/><nd ref='3'/><tag k='highway' v='residential'/></way>
              <relation id='20'><member type='way' ref='10' role='outer'/><tag k='type' v='multipolygon'/></relation>
            </osm>"#,
        )
    }

    fn run(query: &str) -> Vec<Primitive> {
        run_selected(query, &[])
    }

    fn run_selected(query: &str, selected: &[Primitive]) -> Vec<Primitive> {
        SearchQuery::parse(query).unwrap().select(&data(), selected)
    }

    #[test]
    fn type_and_key_terms() {
        assert_eq!(
            run("type:node"),
            vec![Primitive::Node(1), Primitive::Node(2), Primitive::Node(3)]
        );
        assert_eq!(run("highway"), vec![Primitive::Node(1), Primitive::Way(11)]);
        assert_eq!(run("highway=residential"), vec![Primitive::Way(11)]);
        assert_eq!(run("highway~cross"), vec![Primitive::Node(1)]);
        assert_eq!(run("type:way highway"), vec![Primitive::Way(11)]);
    }

    #[test]
    fn negation_and_boolean_operators() {
        assert_eq!(
            run("-highway type:node"),
            vec![Primitive::Node(2), Primitive::Node(3)]
        );
        assert_eq!(
            run("amenity=bench or highway=residential"),
            vec![Primitive::Node(2), Primitive::Way(11)]
        );
        assert_eq!(
            run("(type:node or type:relation) -amenity"),
            vec![
                Primitive::Node(1),
                Primitive::Node(3),
                Primitive::Relation(20)
            ]
        );
    }

    #[test]
    fn id_selected_modified_and_untagged() {
        assert_eq!(run("id:11"), vec![Primitive::Way(11)]);
        assert_eq!(
            run_selected("selected", &[Primitive::Node(2)]),
            vec![Primitive::Node(2)]
        );
        assert!(run("modified").is_empty(), "nothing is marked modified");
        assert_eq!(run("untagged type:node"), vec![Primitive::Node(3)]);
        assert_eq!(run("all type:relation"), vec![Primitive::Relation(20)]);
    }

    #[test]
    fn role_and_tag_not_equal() {
        assert_eq!(run("role:outer"), vec![Primitive::Relation(20)]);
        assert_eq!(
            run("type:node highway!=crossing"),
            vec![Primitive::Node(2), Primitive::Node(3)]
        );
    }

    #[test]
    fn parse_errors_are_reported() {
        assert!(SearchQuery::parse("").is_err());
        assert!(SearchQuery::parse("(type:node").is_err());
        assert!(SearchQuery::parse("type:area").is_err());
        assert!(SearchQuery::parse("id:x").is_err());
        assert!(SearchQuery::parse(")").is_err());
    }

    #[test]
    fn more_malformed_queries_are_errors_not_panics() {
        for query in [
            "",
            "(",
            ")",
            "()",
            "((all)",
            "all)",
            "type:",
            "type:node,",
            "id:",
            "uid:",
            "name=\"unterminated",
            "type:node and",
            "- ",
            "!",
            "id:999999999999999999999999",
        ] {
            assert!(SearchQuery::parse(query).is_err(), "{query:?}");
        }
        // Control characters and a huge single token are handled linearly.
        assert!(SearchQuery::parse("name=\u{0}\u{1}").is_ok());
        let long = format!("name={}", "a".repeat(1_000_000));
        let query = SearchQuery::parse(&long).expect("a long token parses");
        assert!(query.select(&data(), &[]).is_empty());
    }

    #[test]
    fn deeply_nested_queries_are_rejected_instead_of_overflowing() {
        let parens = format!("{}all{}", "(".repeat(100_000), ")".repeat(100_000));
        assert!(SearchQuery::parse(&parens).is_err());
        let spaced = format!("{}all", "- ".repeat(100_000));
        assert!(SearchQuery::parse(&spaced).is_err());
        let dashes = format!("{}all", "-".repeat(100_000));
        assert!(SearchQuery::parse(&dashes).is_err());
        // What a person writes still parses.
        assert!(SearchQuery::parse("((type:node and highway) or -amenity)").is_ok());
    }

    #[test]
    fn deleted_primitives_never_match() {
        let mut data = data();
        data.nodes.get_mut(&2).unwrap().deleted = true;
        let query = SearchQuery::parse("type:node").unwrap();
        assert_eq!(
            query.select(&data, &[]),
            vec![Primitive::Node(1), Primitive::Node(3)]
        );
    }

    fn tag_map(pairs: &[(&str, &str)]) -> Tags {
        let mut tags = Tags::new();
        for (key, value) in pairs {
            tags.put(*key, *value);
        }
        tags
    }

    #[test]
    fn matches_tags_evaluates_tag_terms_only() {
        let query = SearchQuery::parse("power=plant -(\"plant:source\"=biofuel|\"plant:source\"=solar)").unwrap();
        assert!(query.matches_tags(&tag_map(&[("power", "plant")])));
        assert!(query.matches_tags(&tag_map(&[("power", "plant"), ("plant:source", "wind")])));
        assert!(!query.matches_tags(&tag_map(&[("power", "plant"), ("plant:source", "solar")])));
        assert!(!query.matches_tags(&tag_map(&[("power", "generator")])));
        // Primitive-only terms cannot match a bare tag map.
        assert!(!SearchQuery::parse("type:node").unwrap().matches_tags(&tag_map(&[])));
        assert!(!SearchQuery::parse("id:1").unwrap().matches_tags(&tag_map(&[])));
        // `|` is OR, like JOSM's tokenizer.
        let either = SearchQuery::parse("a=1|b=2").unwrap();
        assert!(either.matches_tags(&tag_map(&[("a", "1")])));
        assert!(either.matches_tags(&tag_map(&[("b", "2")])));
        assert!(!either.matches_tags(&tag_map(&[("c", "3")])));
        // Negation matches an absent key.
        let not_node_network = SearchQuery::parse("-\"network:type\"=node_network").unwrap();
        assert!(not_node_network.matches_tags(&tag_map(&[("type", "route")])));
        assert!(!not_node_network.matches_tags(&tag_map(&[("network:type", "node_network")])));
    }

    #[test]
    fn matches_view_adds_the_primitive_type_and_id() {
        let tags = tag_map(&[("highway", "residential"), ("name", "Main")]);
        assert!(SearchQuery::parse("type:way highway")
            .unwrap()
            .matches_view("way", 10, &tags));
        assert!(!SearchQuery::parse("type:node highway")
            .unwrap()
            .matches_view("way", 10, &tags));
        assert!(SearchQuery::parse("id:10 highway=residential")
            .unwrap()
            .matches_view("way", 10, &tags));
        assert!(!SearchQuery::parse("id:11 highway=residential")
            .unwrap()
            .matches_view("way", 10, &tags));
        // Selection and metadata have no view and never match.
        assert!(!SearchQuery::parse("selected")
            .unwrap()
            .matches_view("way", 10, &tags));
        assert!(!SearchQuery::parse("modified")
            .unwrap()
            .matches_view("way", 10, &tags));
    }

    #[test]
    fn quoted_values_keep_spaces() {
        let data = crate::xml::parse_str(
            r#"<osm version='0.6'>
              <node id='1' lat='1' lon='2'><tag k='name' v='Main Street'/></node>
            </osm>"#,
        );
        let query = SearchQuery::parse("name=\"Main Street\"").unwrap();
        assert_eq!(query.select(&data, &[]), vec![Primitive::Node(1)]);
    }
}
