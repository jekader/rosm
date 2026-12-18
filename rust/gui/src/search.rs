//! JOSM-style search expressions over a data set.
//!
//! This module is pure data code: a tokenizer, a parser and an evaluator with
//! no widget or window dependency. The search dialog ([`crate::ui::menu`])
//! runs it live, the filter dialog and the scripts reuse the same grammar.
//!
//! # Grammar
//!
//! ```text
//! expression := factor ( ("and" | "or" | "xor" | "|" | "^" | "&") expression )?
//!             | factor expression            (implicit AND)
//! factor     := "-" factor | "!" factor | "not" factor
//!             | "(" expression ")" | term
//! ```
//!
//! Binary operators share one precedence and associate to the right, exactly
//! like JOSM's `SearchCompiler` (so `a or b c` is `a or (b and c)`).
//! Parentheses override that. `and`, `or`, `xor` and `not` are
//! case-insensitive; whitespace between two terms is an implicit `and`.
//!
//! Terms:
//!
//! | term | meaning |
//! | --- | --- |
//! | `key=value` | exact tag value (`*` wildcards: `key=*` has any value, `key=` empty or missing) |
//! | `key!=value` | the negation of `key=value` (a missing key matches) |
//! | `key~"regex"` | the value matches the regular expression (search, not full match) |
//! | `key!~"regex"` | the value does not match (a missing key matches) |
//! | `key` | the key exists |
//! | `key:value` | the value contains `value` (case-insensitive) |
//! | `key<value`, `key>value`, `key<=value`, `key>=value` | tag value comparison |
//! | `key?` | the tag is truthy (`yes`, `true`, `1`, `on`) |
//! | `type:node,way,relation`, `type:closed` | primitive type / closed geometry |
//! | `id:1-5`, `version:>2`, `changeset:42` | metadata ranges |
//! | `nodes:>2`, `ways:1-3`, `members:2`, `tags:0` | member and tag counts |
//! | `user:name`, `uid:7` | last editor |
//! | `role:outer` | relation member role |
//! | `preset:"Name"`, `preset:Name` | the named preset applies (unique exact or partial name) |
//! | `mapcss:"selector"`, `[selector]` | the MapCSS selector matches |
//! | `selected`, `modified`, `new`, `deleted`, `incomplete`, `untagged`, `closed`, `all` | state |
//! | `inview`, `indownloadedarea`, `allindownloadedarea` | area selectors |
//!
//! Numeric selectors take a single number (`nodes:2`), an inclusive range
//! (`nodes:1-3`, `nodes:3-`, `nodes:-3`) or a comparison (`nodes:>2`).
//! Ranges are matched after the primitive's own count is computed:
//! `nodes:` is a way's node count (the closing node is not counted twice) or a
//! relation's node members, `ways:` is a node's referring ways or a relation's
//! way members, `relation:` is the number of relations referring to the
//! primitive, `members:` a relation's member count and `tags:` the tag count.
//!
//! Matching is case-sensitive for `=` (like JOSM's exact tag match) and
//! case-insensitive for `~`, `:` and bare-word contains searches. Deleted
//! primitives never match.
//!
//! # Examples
//!
//! ```text
//! type:way highway
//! highway=residential or (building and -name)
//! type:node nodes:>2
//! name~"^Main" inview
//! ```
//!
//! Parse errors carry the character position of the offending token, so the
//! dialog can show a caret under the input instead of failing silently.

use std::cell::OnceCell;
use std::cmp::Ordering;
use std::fmt;

use fancy_regex::Regex;

use crate::mapcss;
use crate::mapcss::data::{DataSet as MapCssDataSet, Prim as MapCssPrim};
use crate::osm::{self, DataSet, PrimitiveRef, Tags};
use rosm_core::preset::{PresetCatalog, PresetItem, PresetKind};

// ---------------------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------------------

/// A search expression that could not be parsed.
///
/// `position` is the zero-based character offset of the offending token; the
/// `Display` form prints the one-based position a user sees.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParseError {
    pub message: String,
    pub position: usize,
}

impl ParseError {
    fn new(message: impl Into<String>, position: usize) -> Self {
        Self {
            message: message.into(),
            position,
        }
    }
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} (at character {})", self.message, self.position + 1)
    }
}

impl std::error::Error for ParseError {}

// ---------------------------------------------------------------------------------------
// Tokenizer
// ---------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TokenKind {
    Word,
    Equals,
    NotEquals,
    Tilde,
    NotTilde,
    Colon,
    Less,
    LessEq,
    Greater,
    GreaterEq,
    LeftParen,
    RightParen,
    Or,
    Xor,
    And,
    Not,
    Question,
    Comma,
    Eof,
}

impl TokenKind {
    fn describe(self) -> &'static str {
        match self {
            TokenKind::Word => "a word",
            TokenKind::Equals => "'='",
            TokenKind::NotEquals => "'!='",
            TokenKind::Tilde => "'~'",
            TokenKind::NotTilde => "'!~'",
            TokenKind::Colon => "':'",
            TokenKind::Less => "'<'",
            TokenKind::LessEq => "'<='",
            TokenKind::Greater => "'>'",
            TokenKind::GreaterEq => "'>='",
            TokenKind::LeftParen => "'('",
            TokenKind::RightParen => "')'",
            TokenKind::Or => "'|' or 'or'",
            TokenKind::Xor => "'^' or 'xor'",
            TokenKind::And => "'&' or 'and'",
            TokenKind::Not => "'-' or '!' or 'not'",
            TokenKind::Question => "'?'",
            TokenKind::Comma => "','",
            TokenKind::Eof => "the end of the expression",
        }
    }
}

#[derive(Clone, Debug)]
struct Token {
    kind: TokenKind,
    /// Text of a word token (already unescaped); empty for operators.
    text: String,
    /// Zero-based character position of the first character.
    start: usize,
}

impl Token {
    fn is_word(&self, keyword: &str) -> bool {
        self.kind == TokenKind::Word && self.text.eq_ignore_ascii_case(keyword)
    }
}

struct Tokenizer {
    chars: Vec<char>,
    pos: usize,
}

impl Tokenizer {
    fn new(text: &str) -> Self {
        Self {
            chars: text.chars().collect(),
            pos: 0,
        }
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn peek_next(&self) -> Option<char> {
        self.chars.get(self.pos + 1).copied()
    }

    fn bump(&mut self) -> Option<char> {
        let c = self.peek();
        if c.is_some() {
            self.pos += 1;
        }
        c
    }

    fn tokenize(mut self) -> Result<Vec<Token>, ParseError> {
        let mut tokens = Vec::new();
        loop {
            while self.peek().is_some_and(char::is_whitespace) {
                self.pos += 1;
            }
            let start = self.pos;
            let had_space = start == 0 || self.chars[start - 1].is_whitespace();
            let previous = tokens.last().map(|token: &Token| token.kind);
            let previous_was_bracket = tokens
                .last()
                .is_some_and(|token| token.kind == TokenKind::Word && token.text.starts_with('['));
            let Some(c) = self.peek() else {
                tokens.push(Token {
                    kind: TokenKind::Eof,
                    text: String::new(),
                    start,
                });
                return Ok(tokens);
            };
            if c == '[' && bracket_starts_selector(had_space, previous, previous_was_bracket) {
                // A `[selector]` clause is read raw: its `=`, `:`, `~`, `!`
                // and inner brackets belong to MapCSS, not to this grammar.
                let text = self.read_bracket();
                tokens.push(Token {
                    kind: TokenKind::Word,
                    text,
                    start,
                });
                continue;
            }
            let kind = match c {
                '(' => self.single(TokenKind::LeftParen),
                ')' => self.single(TokenKind::RightParen),
                ':' => self.single(TokenKind::Colon),
                '=' => self.single(TokenKind::Equals),
                '~' => self.single(TokenKind::Tilde),
                '?' => self.single(TokenKind::Question),
                ',' => self.single(TokenKind::Comma),
                '|' => self.single(TokenKind::Or),
                '^' => self.single(TokenKind::Xor),
                '&' => self.single(TokenKind::And),
                '!' => {
                    self.pos += 1;
                    match self.peek() {
                        Some('=') => {
                            self.pos += 1;
                            TokenKind::NotEquals
                        }
                        Some('~') => {
                            self.pos += 1;
                            TokenKind::NotTilde
                        }
                        _ => TokenKind::Not,
                    }
                }
                '<' => {
                    self.pos += 1;
                    if self.peek() == Some('=') {
                        self.pos += 1;
                        TokenKind::LessEq
                    } else {
                        TokenKind::Less
                    }
                }
                '>' => {
                    self.pos += 1;
                    if self.peek() == Some('=') {
                        self.pos += 1;
                        TokenKind::GreaterEq
                    } else {
                        TokenKind::Greater
                    }
                }
                '-' if !self.peek_next().is_some_and(|next| next.is_ascii_digit()) => {
                    self.pos += 1;
                    TokenKind::Not
                }
                _ => {
                    let text = self.read_word();
                    tokens.push(Token {
                        kind: TokenKind::Word,
                        text,
                        start,
                    });
                    continue;
                }
            };
            tokens.push(Token {
                kind,
                text: String::new(),
                start,
            });
        }
    }

    fn single(&mut self, kind: TokenKind) -> TokenKind {
        self.pos += 1;
        kind
    }

    /// Reads one bare or quoted word, honouring backslash escapes.
    fn read_word(&mut self) -> String {
        if self.peek() == Some('"') {
            self.pos += 1;
            let mut text = String::new();
            while let Some(c) = self.bump() {
                match c {
                    '"' => break,
                    '\\' => {
                        if let Some(escaped) = self.bump() {
                            text.push(escaped);
                        }
                    }
                    _ => text.push(c),
                }
            }
            return text;
        }
        let mut text = String::new();
        while let Some(c) = self.peek() {
            if c.is_whitespace()
                || matches!(
                    c,
                    '"' | '('
                        | ')'
                        | ':'
                        | '='
                        | '~'
                        | '?'
                        | '<'
                        | '>'
                        | '|'
                        | '^'
                        | '&'
                        | ','
                        | '!'
                )
            {
                break;
            }
            if c == '\\' {
                self.pos += 1;
                if let Some(escaped) = self.bump() {
                    text.push(escaped);
                }
                continue;
            }
            text.push(c);
            self.pos += 1;
        }
        text
    }

    /// Reads a `[selector]` clause including its brackets, honouring quoted
    /// strings, escapes and nested attribute conditions. An unterminated
    /// clause runs to the end; the parser reports that as an error.
    fn read_bracket(&mut self) -> String {
        let mut text = String::new();
        let mut depth = 0usize;
        let mut quote: Option<char> = None;
        let mut escaped = false;
        while let Some(c) = self.bump() {
            text.push(c);
            if let Some(q) = quote {
                if escaped {
                    escaped = false;
                } else if c == '\\' {
                    escaped = true;
                } else if c == q {
                    quote = None;
                }
                continue;
            }
            match c {
                '"' | '\'' => quote = Some(c),
                '[' => depth += 1,
                ']' => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        break;
                    }
                }
                _ => {}
            }
        }
        text
    }
}

/// Whether a `[` starts a MapCSS clause rather than, say, a regex class after
/// `~` or a literal tag value after `=`.
fn bracket_starts_selector(
    had_space: bool,
    previous: Option<TokenKind>,
    previous_was_bracket: bool,
) -> bool {
    if matches!(
        previous,
        Some(TokenKind::Tilde | TokenKind::NotTilde | TokenKind::Equals)
    ) {
        return false;
    }
    previous_was_bracket
        || had_space
        || previous.is_none()
        || matches!(
            previous,
            Some(
                TokenKind::Colon
                    | TokenKind::LeftParen
                    | TokenKind::RightParen
                    | TokenKind::And
                    | TokenKind::Or
                    | TokenKind::Xor
                    | TokenKind::Not
                    | TokenKind::Comma
            )
        )
}

// ---------------------------------------------------------------------------------------
// Expression tree
// ---------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BinOp {
    And,
    Or,
    Xor,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CmpOp {
    Less,
    LessEq,
    Greater,
    GreaterEq,
}

impl CmpOp {
    fn matches(self, ordering: Ordering) -> bool {
        match self {
            CmpOp::Less => ordering == Ordering::Less,
            CmpOp::LessEq => ordering != Ordering::Greater,
            CmpOp::Greater => ordering == Ordering::Greater,
            CmpOp::GreaterEq => ordering != Ordering::Less,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PrimitiveKind {
    Node,
    Way,
    Relation,
}

impl PrimitiveKind {
    fn of(primitive: PrimitiveRef) -> Self {
        match primitive {
            PrimitiveRef::Node(_) => Self::Node,
            PrimitiveRef::Way(_) => Self::Way,
            PrimitiveRef::Relation(_) => Self::Relation,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RangeKind {
    Id,
    Version,
    Changeset,
    Nodes,
    Ways,
    Relations,
    Members,
    Tags,
}

#[derive(Debug)]
enum Term {
    TagExists(String),
    TagEquals {
        key: String,
        value: String,
    },
    TagNotEquals {
        key: String,
        value: String,
    },
    TagRegex {
        key: String,
        pattern: Regex,
        negated: bool,
    },
    TagContains {
        key: String,
        value: String,
    },
    TagCompare {
        key: String,
        op: CmpOp,
        value: String,
    },
    BooleanTag {
        key: String,
    },
    Type {
        kinds: Vec<PrimitiveKind>,
        closed: bool,
    },
    Range {
        kind: RangeKind,
        min: i64,
        max: i64,
    },
    RangeCompare {
        kind: RangeKind,
        op: CmpOp,
        value: i64,
    },
    User(Option<String>),
    Uid(i64),
    Role(String),
    /// A resolved preset: its tag template, type restriction and the
    /// `match_expression` compiled into this grammar (when the preset has one).
    Preset {
        item: &'static PresetItem,
        match_expression: Option<Box<Expr>>,
    },
    /// A MapCSS selector, evaluated with the mappaint selector engine.
    MapCss(mapcss::Selector),
    Selected,
    Modified,
    New,
    Deleted,
    Incomplete,
    Untagged,
    Closed,
    InView,
    InDownloadedArea {
        all: bool,
    },
}

#[derive(Debug)]
enum Expr {
    Always,
    Not(Box<Expr>),
    Binary(BinOp, Box<Expr>, Box<Expr>),
    Term(Term),
}

// ---------------------------------------------------------------------------------------
// Parser
// ---------------------------------------------------------------------------------------

/// A parsed, reusable search expression.
#[derive(Debug)]
pub struct SearchQuery {
    expr: Expr,
}

impl SearchQuery {
    /// Parses a search expression. An empty expression matches everything,
    /// like JOSM.
    pub fn parse(text: &str) -> Result<Self, ParseError> {
        Ok(Self {
            expr: parse_expression_text(text)?,
        })
    }

    /// Whether one primitive matches. Deleted primitives never match.
    #[cfg(test)]
    pub fn matches(
        &self,
        data: &DataSet,
        primitive: PrimitiveRef,
        context: &SearchContext<'_>,
    ) -> bool {
        let mut mapcss = MapCssState::default();
        self.matches_with(data, primitive, context, &mut mapcss)
    }

    /// [`Self::matches`] reusing the MapCSS state of a whole selection pass.
    fn matches_with(
        &self,
        data: &DataSet,
        primitive: PrimitiveRef,
        context: &SearchContext<'_>,
        mapcss: &mut MapCssState,
    ) -> bool {
        osm::is_live(data, primitive) && evaluate(&self.expr, data, primitive, context, mapcss)
    }

    /// Every matching live primitive, nodes then ways then relations, each by
    /// id.
    pub fn select(&self, data: &DataSet, context: &SearchContext<'_>) -> Vec<PrimitiveRef> {
        // One MapCSS view and link cache for the whole pass: converting the
        // data set per primitive would be quadratic on a real extract.
        let mut mapcss = MapCssState::default();
        let mut found = Vec::new();
        let mut nodes: Vec<i64> = data.nodes.keys().copied().collect();
        nodes.sort_unstable();
        for id in nodes {
            let primitive = PrimitiveRef::Node(id);
            if self.matches_with(data, primitive, context, &mut mapcss) {
                found.push(primitive);
            }
        }
        let mut ways: Vec<i64> = data.ways.keys().copied().collect();
        ways.sort_unstable();
        for id in ways {
            let primitive = PrimitiveRef::Way(id);
            if self.matches_with(data, primitive, context, &mut mapcss) {
                found.push(primitive);
            }
        }
        let mut relations: Vec<i64> = data.relations.keys().copied().collect();
        relations.sort_unstable();
        for id in relations {
            let primitive = PrimitiveRef::Relation(id);
            if self.matches_with(data, primitive, context, &mut mapcss) {
                found.push(primitive);
            }
        }
        found
    }
}

/// The state a search can look at besides the data set itself.
#[derive(Clone, Copy, Debug, Default)]
pub struct SearchContext<'a> {
    /// The current selection, for `selected`.
    pub selected: &'a [PrimitiveRef],
    /// The visible map rectangle, for `inview`.
    pub view: Option<rosm_core::model::Bounds>,
    /// The downloaded area, for `indownloadedarea`.
    pub downloaded: Option<rosm_core::model::Bounds>,
}

fn token_description(token: &Token) -> String {
    if token.kind == TokenKind::Word {
        format!("'{}'", token.text)
    } else {
        token.kind.describe().to_owned()
    }
}

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
}

impl Parser {
    fn peek(&self) -> &Token {
        &self.tokens[self.pos.min(self.tokens.len() - 1)]
    }

    fn peek_ahead(&self, offset: usize) -> &Token {
        &self.tokens[(self.pos + offset).min(self.tokens.len() - 1)]
    }

    fn next(&mut self) -> Token {
        let token = self.tokens[self.pos.min(self.tokens.len() - 1)].clone();
        if self.pos < self.tokens.len() - 1 {
            self.pos += 1;
        }
        token
    }

    fn take_kind(&mut self, kind: TokenKind) -> Option<Token> {
        if self.peek().kind == kind {
            Some(self.next())
        } else {
            None
        }
    }

    fn take_keyword(&mut self, keyword: &str) -> Option<Token> {
        if self.peek().is_word(keyword) {
            Some(self.next())
        } else {
            None
        }
    }

    fn starts_factor(&self) -> bool {
        let token = self.peek();
        match token.kind {
            TokenKind::Word => {
                !token.is_word("or") && !token.is_word("xor") && !token.is_word("and")
            }
            TokenKind::LeftParen | TokenKind::Not => true,
            _ => false,
        }
    }

    /// JOSM's precedence: one level of right-associative `and`/`or`/`xor`.
    fn parse_expression(&mut self) -> Result<Expr, ParseError> {
        let left = self.parse_unary()?;
        let op = if self.take_keyword("or").is_some() || self.take_kind(TokenKind::Or).is_some() {
            Some(BinOp::Or)
        } else if self.take_keyword("xor").is_some() || self.take_kind(TokenKind::Xor).is_some() {
            Some(BinOp::Xor)
        } else if self.take_keyword("and").is_some() || self.take_kind(TokenKind::And).is_some() {
            Some(BinOp::And)
        } else if self.starts_factor() {
            Some(BinOp::And)
        } else {
            None
        };
        match op {
            Some(op) => {
                let right = self.parse_expression()?;
                Ok(Expr::Binary(op, Box::new(left), Box::new(right)))
            }
            None => Ok(left),
        }
    }

    fn parse_unary(&mut self) -> Result<Expr, ParseError> {
        if self.take_kind(TokenKind::Not).is_some() || self.take_keyword("not").is_some() {
            let inner = self.parse_unary()?;
            return Ok(Expr::Not(Box::new(inner)));
        }
        if self.take_kind(TokenKind::LeftParen).is_some() {
            let inner = self.parse_expression()?;
            if self.take_kind(TokenKind::RightParen).is_none() {
                let token = self.peek();
                return Err(ParseError::new(
                    format!("')' expected, got {}", token_description(token)),
                    token.start,
                ));
            }
            return Ok(inner);
        }
        if self.peek().kind == TokenKind::Word {
            let token = self.next();
            return self.parse_term(token);
        }
        let token = self.peek();
        Err(ParseError::new(
            format!("a search term expected, got {}", token_description(token)),
            token.start,
        ))
    }

    fn parse_term(&mut self, token: Token) -> Result<Expr, ParseError> {
        let Token {
            text: key, start, ..
        } = token;
        match self.peek().kind {
            TokenKind::Equals => {
                self.next();
                let value = self.read_value();
                Ok(Expr::Term(Term::TagEquals { key, value }))
            }
            TokenKind::NotEquals => {
                self.next();
                let value = self.read_value();
                Ok(Expr::Term(Term::TagNotEquals { key, value }))
            }
            TokenKind::Tilde => {
                let position = self.next().start;
                let (pattern, start) = self
                    .read_required_value("a regular expression after '~'")
                    .map_err(|(message, start)| {
                    ParseError::new(message, start.max(position))
                })?;
                Ok(Expr::Term(Term::TagRegex {
                    key,
                    pattern: compile_regex(&pattern, start)?,
                    negated: false,
                }))
            }
            TokenKind::NotTilde => {
                let position = self.next().start;
                let (pattern, start) = self
                    .read_required_value("a regular expression after '!~'")
                    .map_err(|(message, start)| ParseError::new(message, start.max(position)))?;
                Ok(Expr::Term(Term::TagRegex {
                    key,
                    pattern: compile_regex(&pattern, start)?,
                    negated: true,
                }))
            }
            TokenKind::Less | TokenKind::LessEq | TokenKind::Greater | TokenKind::GreaterEq => {
                let op = match self.next().kind {
                    TokenKind::Less => CmpOp::Less,
                    TokenKind::LessEq => CmpOp::LessEq,
                    TokenKind::Greater => CmpOp::Greater,
                    _ => CmpOp::GreaterEq,
                };
                let (value, _) = self
                    .read_required_value("a value to compare with")
                    .map_err(|(message, start)| ParseError::new(message, start))?;
                Ok(Expr::Term(Term::TagCompare { key, op, value }))
            }
            TokenKind::Colon => {
                self.next();
                self.parse_colon(key, start)
            }
            TokenKind::Question => {
                self.next();
                Ok(Expr::Term(Term::BooleanTag { key }))
            }
            _ => self.parse_bare(key, start),
        }
    }

    fn parse_bare(&mut self, key: String, position: usize) -> Result<Expr, ParseError> {
        if key.starts_with('[') {
            return self.parse_mapcss_clause(&key, position);
        }
        let lower = key.to_ascii_lowercase();
        let term = match lower.as_str() {
            "all" => Expr::Always,
            "selected" => Expr::Term(Term::Selected),
            "modified" => Expr::Term(Term::Modified),
            "new" => Expr::Term(Term::New),
            "deleted" => Expr::Term(Term::Deleted),
            "incomplete" => Expr::Term(Term::Incomplete),
            "untagged" => Expr::Term(Term::Untagged),
            "closed" => Expr::Term(Term::Closed),
            "inview" => Expr::Term(Term::InView),
            "indownloadedarea" => Expr::Term(Term::InDownloadedArea { all: false }),
            "allindownloadedarea" => Expr::Term(Term::InDownloadedArea { all: true }),
            "id" | "version" | "changeset" | "nodes" | "ways" | "relation" | "relations"
            | "members" | "tags" | "type" | "user" | "uid" | "role" | "hasrole" | "preset"
            | "mapcss" => {
                return Err(ParseError::new(
                    format!("':' expected after '{key}'"),
                    self.peek().start,
                ));
            }
            _ => Expr::Term(Term::TagExists(key)),
        };
        Ok(term)
    }

    fn parse_colon(&mut self, key: String, key_position: usize) -> Result<Expr, ParseError> {
        match key.to_ascii_lowercase().as_str() {
            "type" => self.parse_type(),
            "id" => self.parse_range(RangeKind::Id),
            "version" => self.parse_range(RangeKind::Version),
            "changeset" => self.parse_range(RangeKind::Changeset),
            "nodes" => self.parse_range(RangeKind::Nodes),
            "ways" => self.parse_range(RangeKind::Ways),
            "relation" | "relations" => self.parse_range(RangeKind::Relations),
            "members" => self.parse_range(RangeKind::Members),
            "tags" => self.parse_range(RangeKind::Tags),
            "preset" => self.parse_preset(key_position),
            "mapcss" => self.parse_mapcss_term(key_position),
            "user" => {
                let value = self.read_value();
                let user = match value.as_str() {
                    "anonymous" => None,
                    other => Some(other.to_owned()),
                };
                Ok(Expr::Term(Term::User(user)))
            }
            "uid" => {
                let (text, start) = self
                    .read_required_value("a numeric uid")
                    .map_err(|(message, start)| ParseError::new(message, start))?;
                let uid = text.parse::<i64>().map_err(|_| {
                    ParseError::new(format!("'{text}' is not a numeric uid"), start)
                })?;
                Ok(Expr::Term(Term::Uid(uid)))
            }
            "role" => Ok(Expr::Term(Term::Role(self.read_value()))),
            "hasrole" => Ok(Expr::Term(Term::Role(self.read_value()))),
            _ => {
                let value = self.read_value();
                if value.is_empty() {
                    Ok(Expr::Term(Term::TagEquals {
                        key,
                        value: "*".to_owned(),
                    }))
                } else {
                    Ok(Expr::Term(Term::TagContains { key, value }))
                }
            }
        }
    }

    fn parse_type(&mut self) -> Result<Expr, ParseError> {
        let mut kinds = Vec::new();
        let mut closed = false;
        loop {
            let token = self.peek().clone();
            if token.kind != TokenKind::Word {
                return Err(ParseError::new(
                    format!(
                        "a primitive type expected, got {}",
                        token_description(&token)
                    ),
                    token.start,
                ));
            }
            match token.text.to_ascii_lowercase().as_str() {
                "node" => kinds.push(PrimitiveKind::Node),
                "way" => kinds.push(PrimitiveKind::Way),
                "relation" => kinds.push(PrimitiveKind::Relation),
                "closed" => closed = true,
                "area" => {
                    return Err(ParseError::new(
                        "unknown primitive type 'area'; use type:closed or inview".to_owned(),
                        token.start,
                    ));
                }
                other => {
                    return Err(ParseError::new(
                        format!(
                            "unknown primitive type '{other}'; allowed are node, way, relation and closed"
                        ),
                        token.start,
                    ));
                }
            }
            self.next();
            // `type:node|way` and `type:node,way` list types; a `|` followed by
            // something that is not a type stays the boolean OR.
            let separator = match self.peek().kind {
                TokenKind::Comma => true,
                TokenKind::Or => {
                    let next = self.peek_ahead(1);
                    next.kind == TokenKind::Word
                        && matches!(
                            next.text.to_ascii_lowercase().as_str(),
                            "node" | "way" | "relation" | "closed"
                        )
                }
                _ => false,
            };
            if separator {
                self.next();
            } else {
                break;
            }
        }
        Ok(Expr::Term(Term::Type { kinds, closed }))
    }

    fn parse_range(&mut self, kind: RangeKind) -> Result<Expr, ParseError> {
        let op = match self.peek().kind {
            TokenKind::Less => Some(CmpOp::Less),
            TokenKind::LessEq => Some(CmpOp::LessEq),
            TokenKind::Greater => Some(CmpOp::Greater),
            TokenKind::GreaterEq => Some(CmpOp::GreaterEq),
            _ => None,
        };
        if op.is_some() {
            self.next();
        }
        let token = self.peek().clone();
        let (text, start) = self
            .read_required_value("a number or range")
            .map_err(|(message, start)| ParseError::new(message, start))?;
        if let Some(op) = op {
            let value = text
                .parse::<i64>()
                .map_err(|_| ParseError::new(format!("'{text}' is not a number"), start))?;
            return Ok(Expr::Term(Term::RangeCompare { kind, op, value }));
        }
        let (min, max) = parse_range_text(&text).ok_or_else(|| {
            ParseError::new(
                format!("'{text}' is not a number or a range like 1-5"),
                token.start,
            )
        })?;
        Ok(Expr::Term(Term::Range { kind, min, max }))
    }

    fn parse_preset(&mut self, key_position: usize) -> Result<Expr, ParseError> {
        let (name, position) = self
            .read_required_value("a preset name after 'preset:'")
            .map_err(|(message, start)| ParseError::new(message, start.max(key_position)))?;
        let item = resolve_preset(&name).map_err(|message| ParseError::new(message, position))?;
        let match_expression = match &item.match_expression {
            Some(text) => Some(Box::new(parse_expression_text(text).map_err(|error| {
                ParseError::new(
                    format!(
                        "the match expression of preset '{}' is invalid: {}",
                        item.name, error.message
                    ),
                    position,
                )
            })?)),
            None => None,
        };
        Ok(Expr::Term(Term::Preset {
            item,
            match_expression,
        }))
    }

    fn parse_mapcss_term(&mut self, key_position: usize) -> Result<Expr, ParseError> {
        let (text, position) = self
            .read_required_value("a MapCSS selector after 'mapcss:'")
            .map_err(|(message, start)| ParseError::new(message, start.max(key_position)))?;
        mapcss_term(&text, position)
    }

    /// A trailing `[selector]` clause. The brackets are part of the token, so
    /// an unterminated clause is reported here instead of matching nothing.
    fn parse_mapcss_clause(&self, text: &str, position: usize) -> Result<Expr, ParseError> {
        let inner = text
            .strip_prefix('[')
            .and_then(|rest| rest.strip_suffix(']'))
            .ok_or_else(|| {
                ParseError::new(
                    "unterminated MapCSS selector: ']' expected".to_owned(),
                    position,
                )
            })?;
        mapcss_term(inner, position)
    }

    fn read_value(&mut self) -> String {
        if self.peek().kind == TokenKind::Word {
            self.next().text
        } else {
            String::new()
        }
    }

    fn read_required_value(&mut self, expected: &str) -> Result<(String, usize), (String, usize)> {
        let token = self.peek().clone();
        if token.kind == TokenKind::Word {
            self.next();
            Ok((token.text, token.start))
        } else {
            Err((
                format!("{expected} expected, got {}", token_description(&token)),
                token.start,
            ))
        }
    }
}

/// Parses one complete expression, as [`SearchQuery::parse`] does but without
/// wrapping it. Also used for a preset's `match_expression`.
fn parse_expression_text(text: &str) -> Result<Expr, ParseError> {
    let tokens = Tokenizer::new(text).tokenize()?;
    let mut parser = Parser { tokens, pos: 0 };
    let expr = if parser.peek().kind == TokenKind::Eof {
        Expr::Always
    } else {
        parser.parse_expression()?
    };
    if parser.peek().kind != TokenKind::Eof {
        let token = parser.peek();
        return Err(ParseError::new(
            format!("unexpected {}", token_description(token)),
            token.start,
        ));
    }
    Ok(expr)
}

/// Resolves a preset name against the embedded JOSM catalogue: an exact
/// case-insensitive name first, else a unique case-insensitive substring.
fn resolve_preset(name: &str) -> Result<&'static PresetItem, String> {
    let query = name.trim();
    if query.is_empty() {
        return Err("the name of the preset is required".to_owned());
    }
    let catalog = PresetCatalog::embedded();
    let exact: Vec<&'static PresetItem> = catalog
        .items
        .iter()
        .filter(|item| item.name.eq_ignore_ascii_case(query))
        .collect();
    match exact.len() {
        0 => {}
        1 => return Ok(exact[0]),
        _ => return Err(ambiguous_preset(query, &exact)),
    }
    let lower = query.to_lowercase();
    let partial: Vec<&'static PresetItem> = catalog
        .items
        .iter()
        .filter(|item| item.name.to_lowercase().contains(&lower))
        .collect();
    match partial.len() {
        0 => Err(format!("unknown preset '{query}'")),
        1 => Ok(partial[0]),
        _ => Err(ambiguous_preset(query, &partial)),
    }
}

fn ambiguous_preset(query: &str, candidates: &[&PresetItem]) -> String {
    let mut names: Vec<String> = candidates.iter().take(8).map(|item| item.label()).collect();
    if candidates.len() > names.len() {
        names.push(format!("and {} more", candidates.len() - names.len()));
    }
    format!(
        "the preset name '{query}' is ambiguous: {}",
        names.join(", ")
    )
}

/// Parses a MapCSS selector and turns it into a term, or explains why not.
///
/// A bare condition list (`amenity=bench`, `.class`, `:closed`) is accepted as
/// shorthand for a selector on any primitive (`*[...]`), the same convenience
/// the `[selector]` clause has.
fn mapcss_term(text: &str, position: usize) -> Result<Expr, ParseError> {
    let text = text.trim();
    if text.is_empty() {
        return Err(ParseError::new(
            "a MapCSS selector is required".to_owned(),
            position,
        ));
    }
    let selector = mapcss::parse_selector(text).or_else(|| {
        if text.starts_with('[') {
            return None;
        }
        mapcss::parse_selector(&format!("*{text}"))
            .or_else(|| mapcss::parse_selector(&format!("*[{text}]")))
    });
    let selector = selector.ok_or_else(|| {
        ParseError::new(
            format!("the MapCSS selector \"{text}\" is invalid"),
            position,
        )
    })?;
    Ok(Expr::Term(Term::MapCss(selector)))
}

fn parse_range_text(text: &str) -> Option<(i64, i64)> {
    if let Some((from, to)) = text.split_once('-') {
        let min = if from.is_empty() {
            0
        } else {
            from.parse::<i64>().ok()?
        };
        let max = if to.is_empty() {
            i64::MAX
        } else {
            to.parse::<i64>().ok()?
        };
        Some((min.min(max), max.max(min)))
    } else {
        let value = text.parse::<i64>().ok()?;
        Some((value, value))
    }
}

/// Compiles a search regex like JOSM: DOTALL and case-insensitive by default
/// (an inline `(?-i)` still wins), with the value searched, not fully matched.
fn compile_regex(pattern: &str, position: usize) -> Result<Regex, ParseError> {
    fancy_regex::RegexBuilder::new(&format!("(?s){pattern}"))
        .case_insensitive(true)
        .build()
        .map_err(|error| {
            ParseError::new(
                format!("the regex \"{pattern}\" is invalid: {error}"),
                position,
            )
        })
}

// ---------------------------------------------------------------------------------------
// Evaluator
// ---------------------------------------------------------------------------------------

/// Per-search MapCSS state. The data-set view and the link-match cache are
/// built once per [`SearchQuery::select`] pass; a single [`SearchQuery::matches`]
/// call builds them for that one primitive.
#[derive(Default)]
struct MapCssState {
    data: OnceCell<MapCssDataSet>,
    link_cache: mapcss::LinkMatchCache,
}

impl MapCssState {
    fn matches(
        &mut self,
        data: &DataSet,
        selector: &mapcss::Selector,
        primitive: PrimitiveRef,
    ) -> bool {
        let dataset = self.data.get_or_init(|| MapCssDataSet::from_core(data));
        // A search selector has no style cascade, so no classes are set yet;
        // class conditions still evaluate (`.x` is false, `!.x` is true).
        let classes = std::collections::HashSet::new();
        let env = mapcss::Env {
            ds: dataset,
            classes: &classes,
            // No zoom in a search: `|z…` ranges do not restrict the match.
            zoom: None,
        };
        let mut state = mapcss::MatchState::default();
        selector.matches(
            &env,
            mapcss_primitive(primitive),
            &mut state,
            &mut self.link_cache,
        )
    }
}

fn mapcss_primitive(primitive: PrimitiveRef) -> MapCssPrim {
    match primitive {
        PrimitiveRef::Node(id) => MapCssPrim::Node(id),
        PrimitiveRef::Way(id) => MapCssPrim::Way(id),
        PrimitiveRef::Relation(id) => MapCssPrim::Relation(id),
    }
}

/// The preset type JOSM tests a primitive as (`TaggingPresetType.forPrimitive`):
/// a closed way is a closed way (not a way), and only a `type=multipolygon`
/// relation is a multipolygon.
fn preset_kind(data: &DataSet, primitive: PrimitiveRef, tags: &Tags) -> PresetKind {
    match primitive {
        PrimitiveRef::Node(_) => PresetKind::Node,
        PrimitiveRef::Way(id) => {
            if data
                .way(id)
                .is_some_and(|way| way.nodes.len() >= 3 && way.nodes.first() == way.nodes.last())
            {
                PresetKind::ClosedWay
            } else {
                PresetKind::Way
            }
        }
        PrimitiveRef::Relation(_) => match tags.get("type") {
            Some("multipolygon") => PresetKind::Multipolygon,
            _ => PresetKind::Relation,
        },
    }
}

fn evaluate(
    expr: &Expr,
    data: &DataSet,
    primitive: PrimitiveRef,
    context: &SearchContext<'_>,
    mapcss: &mut MapCssState,
) -> bool {
    match expr {
        Expr::Always => true,
        Expr::Not(inner) => !evaluate(inner, data, primitive, context, mapcss),
        Expr::Binary(BinOp::And, left, right) => {
            evaluate(left, data, primitive, context, mapcss)
                && evaluate(right, data, primitive, context, mapcss)
        }
        Expr::Binary(BinOp::Or, left, right) => {
            evaluate(left, data, primitive, context, mapcss)
                || evaluate(right, data, primitive, context, mapcss)
        }
        Expr::Binary(BinOp::Xor, left, right) => {
            evaluate(left, data, primitive, context, mapcss)
                != evaluate(right, data, primitive, context, mapcss)
        }
        Expr::Term(term) => evaluate_term(term, data, primitive, context, mapcss),
    }
}

fn evaluate_term(
    term: &Term,
    data: &DataSet,
    primitive: PrimitiveRef,
    context: &SearchContext<'_>,
    mapcss: &mut MapCssState,
) -> bool {
    let Some(tags) = osm::tags_of(data, primitive) else {
        return false;
    };
    match term {
        Term::TagExists(key) => tags.contains_key(key),
        Term::TagEquals { key, value } => tag_equals(tags, key, value),
        Term::TagNotEquals { key, value } => !tag_equals(tags, key, value),
        Term::TagRegex {
            key,
            pattern,
            negated,
        } => {
            let found = tags.iter().any(|(tag_key, tag_value)| {
                (key == "*" || tag_key == key)
                    && pattern
                        .find(tag_value)
                        .map(|m| m.is_some())
                        .unwrap_or(false)
            });
            found != *negated
        }
        Term::TagContains { key, value } => {
            let wanted = value.to_lowercase();
            tags.iter().any(|(tag_key, tag_value)| {
                (key == "*" || tag_key == key) && tag_value.to_lowercase().contains(&wanted)
            })
        }
        Term::TagCompare { key, op, value } => tags
            .get(key)
            .is_some_and(|actual| op.matches(compare_values(actual, value))),
        Term::BooleanTag { key } => tags.get(key).is_some_and(is_truthy),
        Term::Type { kinds, closed } => {
            (kinds.is_empty() || kinds.contains(&PrimitiveKind::of(primitive)))
                && (!closed || is_closed(data, primitive))
        }
        Term::Range { kind, min, max } => {
            range_value(kind, data, primitive).is_some_and(|value| value >= *min && value <= *max)
        }
        Term::RangeCompare { kind, op, value } => {
            range_value(kind, data, primitive).is_some_and(|actual| op.matches(actual.cmp(value)))
        }
        Term::User(user) => match user {
            None => primitive_meta(data, primitive).is_none_or(|meta| meta.user.is_none()),
            Some(name) => primitive_meta(data, primitive)
                .is_some_and(|meta| meta.user.as_deref() == Some(name)),
        },
        Term::Uid(uid) => {
            primitive_meta(data, primitive).is_some_and(|meta| meta.uid == Some(*uid))
        }
        Term::Role(role) => has_role(data, primitive, role),
        Term::Preset {
            item,
            match_expression,
        } => {
            if !item.matches_kind(preset_kind(data, primitive, tags)) {
                return false;
            }
            if let Some(expression) = match_expression
                && !evaluate(expression, data, primitive, context, mapcss)
            {
                return false;
            }
            item.matches_tags(tags)
        }
        Term::MapCss(selector) => mapcss.matches(data, selector, primitive),
        Term::Selected => context.selected.contains(&primitive),
        Term::Modified => is_modified(data, primitive),
        Term::New => primitive.id() <= 0,
        Term::Deleted => false,
        Term::Incomplete => is_incomplete(data, primitive),
        Term::Untagged => tags.is_empty() && !is_incomplete(data, primitive),
        Term::Closed => is_closed(data, primitive),
        Term::InView => context
            .view
            .is_some_and(|bounds| geometry_in_bounds(data, primitive, &bounds, false)),
        Term::InDownloadedArea { all } => context
            .downloaded
            .or(data.bounds)
            .is_some_and(|bounds| geometry_in_bounds(data, primitive, &bounds, *all)),
    }
}

fn tag_equals(tags: &Tags, key: &str, value: &str) -> bool {
    if key == "*" {
        if value == "*" {
            return !tags.is_empty();
        }
        return tags.iter().any(|(_, tag_value)| tag_value == value);
    }
    match tags.get(key) {
        None => value.is_empty(),
        Some(actual) if value == "*" => !actual.is_empty(),
        Some(actual) if value.is_empty() => actual.is_empty(),
        Some(actual) => actual == value,
    }
}

fn is_truthy(value: &str) -> bool {
    matches!(
        value.to_ascii_lowercase().as_str(),
        "yes" | "true" | "1" | "on"
    )
}

fn compare_values(actual: &str, reference: &str) -> Ordering {
    match (actual.parse::<f64>(), reference.parse::<f64>()) {
        (Ok(a), Ok(b)) => a.partial_cmp(&b).unwrap_or(Ordering::Equal),
        _ => actual.cmp(reference),
    }
}

/// A view of the metadata a search can see, across the three primitive kinds.
struct MetaView<'a> {
    user: Option<&'a str>,
    uid: Option<i64>,
    version: u32,
    changeset: Option<i64>,
    modified: bool,
}

fn primitive_meta(data: &DataSet, primitive: PrimitiveRef) -> Option<MetaView<'_>> {
    match primitive {
        PrimitiveRef::Node(id) => data.node(id).map(|node| MetaView {
            user: node.meta.user.as_deref(),
            uid: node.meta.uid,
            version: node.meta.version,
            changeset: node.meta.changeset,
            modified: node.modified,
        }),
        PrimitiveRef::Way(id) => data.way(id).map(|way| MetaView {
            user: way.meta.user.as_deref(),
            uid: way.meta.uid,
            version: way.meta.version,
            changeset: way.meta.changeset,
            modified: way.modified,
        }),
        PrimitiveRef::Relation(id) => data.relation(id).map(|relation| MetaView {
            user: relation.meta.user.as_deref(),
            uid: relation.meta.uid,
            version: relation.meta.version,
            changeset: relation.meta.changeset,
            modified: relation.modified,
        }),
    }
}

fn is_modified(data: &DataSet, primitive: PrimitiveRef) -> bool {
    primitive_meta(data, primitive).is_some_and(|meta| meta.modified)
}

fn is_closed(data: &DataSet, primitive: PrimitiveRef) -> bool {
    match primitive {
        PrimitiveRef::Way(id) => data
            .way(id)
            .is_some_and(|way| way.nodes.len() >= 3 && way.nodes.first() == way.nodes.last()),
        _ => false,
    }
}

fn is_incomplete(data: &DataSet, primitive: PrimitiveRef) -> bool {
    match primitive {
        PrimitiveRef::Node(_) => false,
        PrimitiveRef::Way(id) => data
            .way(id)
            .is_some_and(|way| way.nodes.iter().any(|node| data.node(*node).is_none())),
        PrimitiveRef::Relation(id) => data.relation(id).is_some_and(|relation| {
            relation
                .members
                .iter()
                .any(|member| match member.kind.as_str() {
                    "node" => data.node(member.id).is_none(),
                    "way" => data.way(member.id).is_none(),
                    "relation" => data.relation(member.id).is_none(),
                    _ => true,
                })
        }),
    }
}

fn has_role(data: &DataSet, primitive: PrimitiveRef, role: &str) -> bool {
    // JOSM's Role criterion matches a primitive through the relations that
    // contain it, not the relation that owns the member.
    let kind = primitive.kind();
    data.relations.values().any(|relation| {
        !relation.deleted
            && relation.members.iter().any(|member| {
                member.kind == kind && member.id == primitive.id() && member.role == role
            })
    })
}

fn range_value(kind: &RangeKind, data: &DataSet, primitive: PrimitiveRef) -> Option<i64> {
    match kind {
        RangeKind::Id => Some(primitive.id().max(0)),
        RangeKind::Version => primitive_meta(data, primitive).map(|meta| i64::from(meta.version)),
        RangeKind::Changeset => primitive_meta(data, primitive).and_then(|meta| meta.changeset),
        RangeKind::Nodes => match primitive {
            PrimitiveRef::Way(id) => data.way(id).map(|way| {
                let closed = way.nodes.len() > 1 && way.nodes.first() == way.nodes.last();
                (way.nodes.len() - usize::from(closed)) as i64
            }),
            PrimitiveRef::Relation(id) => data.relation(id).map(|relation| {
                relation
                    .members
                    .iter()
                    .filter(|member| member.kind == "node")
                    .count() as i64
            }),
            PrimitiveRef::Node(_) => None,
        },
        RangeKind::Ways => match primitive {
            PrimitiveRef::Node(id) => Some(
                data.ways
                    .values()
                    .filter(|way| !way.deleted && way.nodes.contains(&id))
                    .count() as i64,
            ),
            PrimitiveRef::Relation(id) => data.relation(id).map(|relation| {
                relation
                    .members
                    .iter()
                    .filter(|member| member.kind == "way")
                    .count() as i64
            }),
            PrimitiveRef::Way(_) => None,
        },
        RangeKind::Relations => {
            let kind = primitive.kind();
            Some(
                data.relations
                    .values()
                    .filter(|relation| {
                        !relation.deleted
                            && relation
                                .members
                                .iter()
                                .any(|member| member.kind == kind && member.id == primitive.id())
                    })
                    .count() as i64,
            )
        }
        RangeKind::Members => match primitive {
            PrimitiveRef::Relation(id) => data
                .relation(id)
                .map(|relation| relation.members.len() as i64),
            _ => None,
        },
        RangeKind::Tags => osm::tags_of(data, primitive).map(|tags| tags.len() as i64),
    }
}

/// Every coordinate a primitive is made of, for the area selectors.
fn geometry_in_bounds(
    data: &DataSet,
    primitive: PrimitiveRef,
    bounds: &rosm_core::model::Bounds,
    all: bool,
) -> bool {
    let mut points = Vec::new();
    let mut seen = std::collections::HashSet::new();
    collect_points(data, primitive, &mut points, &mut seen, 0);
    if points.is_empty() {
        return false;
    }
    if all {
        points.iter().all(|(lat, lon)| bounds.contains(*lon, *lat))
    } else {
        points.iter().any(|(lat, lon)| bounds.contains(*lon, *lat))
    }
}

fn collect_points(
    data: &DataSet,
    primitive: PrimitiveRef,
    points: &mut Vec<(f64, f64)>,
    seen: &mut std::collections::HashSet<PrimitiveRef>,
    depth: usize,
) {
    if depth > 8 || !seen.insert(primitive) {
        return;
    }
    match primitive {
        PrimitiveRef::Node(id) => {
            if let Some(node) = data.node(id).filter(|node| !node.deleted) {
                points.push((node.lat, node.lon));
            }
        }
        PrimitiveRef::Way(id) => {
            if let Some(way) = data.way(id).filter(|way| !way.deleted) {
                for node in &way.nodes {
                    collect_points(data, PrimitiveRef::Node(*node), points, seen, depth + 1);
                }
            }
        }
        PrimitiveRef::Relation(id) => {
            if let Some(relation) = data.relation(id).filter(|relation| !relation.deleted) {
                for member in &relation.members {
                    let primitive = match member.kind.as_str() {
                        "node" => PrimitiveRef::Node(member.id),
                        "way" => PrimitiveRef::Way(member.id),
                        "relation" => PrimitiveRef::Relation(member.id),
                        _ => continue,
                    };
                    collect_points(data, primitive, points, seen, depth + 1);
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------------------
// Result helpers
// ---------------------------------------------------------------------------------------

/// Counts of a result list by primitive type: (nodes, ways, relations).
pub fn result_counts(results: &[PrimitiveRef]) -> (usize, usize, usize) {
    let mut counts = (0, 0, 0);
    for primitive in results {
        match primitive {
            PrimitiveRef::Node(_) => counts.0 += 1,
            PrimitiveRef::Way(_) => counts.1 += 1,
            PrimitiveRef::Relation(_) => counts.2 += 1,
        }
    }
    counts
}

/// One result row as `type id name`, with the `name` tag when there is one.
pub fn result_row(data: &DataSet, primitive: PrimitiveRef) -> String {
    osm::row_label(data, primitive)
}

// ---------------------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use rosm_core::model::Bounds;

    fn data() -> DataSet {
        rosm_core::xml::parse_str(
            r#"<osm version='0.6'>
              <bounds minlat='0' minlon='0' maxlat='10' maxlon='10'/>
              <node id='1' lat='1' lon='1' user='alice' uid='7'><tag k='highway' v='crossing'/><tag k='name' v='A'/></node>
              <node id='2' lat='2' lon='2' user='bob' uid='8'><tag k='amenity' v='bench'/></node>
              <node id='3' lat='3' lon='3'/>
              <node id='4' lat='30' lon='30'><tag k='name' v='Main Street'/><tag k='shop' v='bakery'/></node>
              <way id='10' user='alice'><nd ref='1'/><nd ref='2'/></way>
              <way id='11'><nd ref='2'/><nd ref='3'/><tag k='highway' v='residential'/><tag k='name' v='Residential Road'/></way>
              <way id='12'><nd ref='1'/><nd ref='2'/><nd ref='3'/><nd ref='1'/><tag k='building' v='yes'/></way>
              <relation id='20'><member type='way' ref='10' role='outer'/><member type='node' ref='2' role='label'/><tag k='type' v='multipolygon'/><tag k='name' v='Park'/></relation>
              <relation id='21'><member type='relation' ref='20' role='subarea'/><tag k='type' v='boundary'/></relation>
            </osm>"#,
        )
    }

    fn primitive(text: &str) -> PrimitiveRef {
        let (kind, id) = text.split_at(1);
        let id = id.parse().expect("id");
        match kind {
            "n" => PrimitiveRef::Node(id),
            "w" => PrimitiveRef::Way(id),
            "r" => PrimitiveRef::Relation(id),
            other => panic!("bad primitive {other}"),
        }
    }

    fn view() -> Bounds {
        Bounds {
            min_lat: 0.0,
            min_lon: 0.0,
            max_lat: 5.0,
            max_lon: 5.0,
        }
    }

    fn downloaded() -> Bounds {
        Bounds {
            min_lat: 0.0,
            min_lon: 0.0,
            max_lat: 10.0,
            max_lon: 10.0,
        }
    }

    fn context() -> SearchContext<'static> {
        SearchContext {
            selected: &[],
            view: Some(view()),
            downloaded: Some(downloaded()),
        }
    }

    fn run(expression: &str) -> Vec<PrimitiveRef> {
        let data = data();
        let context = context();
        SearchQuery::parse(expression)
            .unwrap_or_else(|error| panic!("{expression:?} did not parse: {error}"))
            .select(&data, &context)
    }

    /// Every live primitive in the order `select` produces: nodes, ways,
    /// relations, each by id.
    fn all_primitives(data: &DataSet) -> Vec<PrimitiveRef> {
        let mut found = Vec::new();
        let mut nodes: Vec<i64> = data.nodes.keys().copied().collect();
        nodes.sort_unstable();
        found.extend(nodes.into_iter().map(PrimitiveRef::Node));
        let mut ways: Vec<i64> = data.ways.keys().copied().collect();
        ways.sort_unstable();
        found.extend(ways.into_iter().map(PrimitiveRef::Way));
        let mut relations: Vec<i64> = data.relations.keys().copied().collect();
        relations.sort_unstable();
        found.extend(relations.into_iter().map(PrimitiveRef::Relation));
        found
    }

    fn expect(expression: &str, wanted: &[&str]) {
        let expected: Vec<PrimitiveRef> = wanted.iter().map(|text| primitive(text)).collect();
        let actual = run(expression);
        assert_eq!(actual, expected, "expression {expression:?}");
    }

    /// The expression table: each row is an expression and the primitives it
    /// must match, in result order.
    #[test]
    fn expression_table() {
        let table: &[(&str, &[&str])] = &[
            // type selectors
            ("type:node", &["n1", "n2", "n3", "n4"]),
            ("type:way", &["w10", "w11", "w12"]),
            ("type:relation", &["r20", "r21"]),
            (
                "type:node,way",
                &["n1", "n2", "n3", "n4", "w10", "w11", "w12"],
            ),
            (
                "type:node|way",
                &["n1", "n2", "n3", "n4", "w10", "w11", "w12"],
            ),
            ("type:closed", &["w12"]),
            ("closed", &["w12"]),
            // tag terms
            ("highway", &["n1", "w11"]),
            ("highway=crossing", &["n1"]),
            ("type:node highway!=crossing", &["n2", "n3", "n4"]),
            ("highway=*", &["n1", "w11"]),
            ("type:way highway=", &["w10", "w12"]),
            ("name", &["n1", "n4", "w11", "r20"]),
            ("-name", &["n2", "n3", "w10", "w12", "r21"]),
            ("not name", &["n2", "n3", "w10", "w12", "r21"]),
            ("name:Main", &["n4"]),
            ("name=\"Main Street\"", &["n4"]),
            ("type:way name:Residential", &["w11"]),
            ("type:node name=A", &["n1"]),
            // regex
            ("name~\"^A$\"", &["n1"]),
            ("type:node name!~\"^A$\"", &["n2", "n3", "n4"]),
            ("name~\"Road\"", &["w11"]),
            ("name~\"(?i)road\"", &["w11"]),
            // booleans and precedence
            ("highway name", &["n1", "w11"]),
            ("highway or amenity", &["n1", "n2", "w11"]),
            (
                "type:node or type:way highway",
                &["n1", "n2", "n3", "n4", "w11"],
            ),
            ("(type:node or type:way) highway", &["n1", "w11"]),
            ("type:node (highway or amenity)", &["n1", "n2"]),
            ("type:node -amenity", &["n1", "n3", "n4"]),
            ("id:10 or id:20", &["w10", "r20"]),
            // numeric selectors
            ("type:way nodes:2", &["w10", "w11"]),
            ("type:way nodes:>2", &["w12"]),
            ("type:way nodes:3-5", &["w12"]),
            ("ways:2", &["n1", "n3"]),
            ("type:node ways:3", &["n2"]),
            ("type:way relation:1", &["w10"]),
            ("members:2", &["r20"]),
            ("tags:2", &["n1", "n4", "w11", "r20"]),
            ("tags:0", &["n3", "w10"]),
            ("id:11", &["w11"]),
            ("type:node id:1-2", &["n1", "n2"]),
            // metadata
            ("user:alice", &["n1", "w10"]),
            ("uid:8", &["n2"]),
            ("user:anonymous", &["n3", "n4", "w11", "w12", "r20", "r21"]),
            // presets
            ("preset:\"Bench\"", &["n2"]),
            ("preset:Bakery", &["n4"]),
            // mapcss
            ("[amenity=bench]", &["n2"]),
            ("mapcss:\"node[amenity=bench]\"", &["n2"]),
            ("[:closed]", &["w12", "r20", "r21"]),
            ("[.not_set]", &[]),
            (
                "[!.not_set]",
                &["n1", "n2", "n3", "n4", "w10", "w11", "w12", "r20", "r21"],
            ),
            ("type:way [building]", &["w12"]),
            ("[way][highway]", &["w11"]),
            ("mapcss:\"relation[type=multipolygon]\"", &["r20"]),
            // state
            ("untagged", &["n3", "w10"]),
            (
                "all",
                &["n1", "n2", "n3", "n4", "w10", "w11", "w12", "r20", "r21"],
            ),
            // areas
            (
                "inview",
                &["n1", "n2", "n3", "w10", "w11", "w12", "r20", "r21"],
            ),
            ("-inview", &["n4"]),
            (
                "indownloadedarea",
                &["n1", "n2", "n3", "w10", "w11", "w12", "r20", "r21"],
            ),
        ];
        for (expression, wanted) in table {
            expect(expression, wanted);
        }
    }

    #[test]
    fn preset_names_resolve_exactly_partially_and_fail_clearly() {
        // Case-insensitive exact name.
        assert_eq!(resolve_preset("bench").unwrap().name, "Bench");
        // An exact name wins even when shorter names are contained in others
        // ("tree" is inside "Living Street").
        assert_eq!(resolve_preset("Tree").unwrap().name, "Tree");
        // Unique partial name.
        assert_eq!(resolve_preset("bake").unwrap().name, "Bakery");

        let ambiguous = resolve_preset("Parking").unwrap_err();
        assert!(ambiguous.contains("ambiguous"), "{ambiguous}");
        assert!(ambiguous.contains("Parking"), "{ambiguous}");

        let unknown = resolve_preset("no such preset").unwrap_err();
        assert!(unknown.contains("unknown preset"), "{unknown}");
        assert!(resolve_preset("  ").unwrap_err().contains("required"));
    }

    #[test]
    fn preset_term_equals_the_preset_engine_applied_to_the_data() {
        let data = data();
        let context = context();
        for name in ["Bench", "Bakery", "Multipolygon"] {
            let item = resolve_preset(name).unwrap();
            let query = SearchQuery::parse(&format!("preset:\"{name}\"")).unwrap();
            let actual = query.select(&data, &context);
            let expected: Vec<PrimitiveRef> = all_primitives(&data)
                .into_iter()
                .filter(|primitive| {
                    let Some(tags) = osm::tags_of(&data, *primitive) else {
                        return false;
                    };
                    item.matches(tags, preset_kind(&data, *primitive, tags))
                })
                .collect();
            assert_eq!(actual, expected, "preset {name}");
        }
    }

    #[test]
    fn preset_match_expression_restricts_the_match() {
        let mut data = data();
        let relation = data.relations.get_mut(&20).unwrap();
        relation.tags.put("power", "plant");
        let context = context();
        let query = SearchQuery::parse("preset:\"Power Plant\"").unwrap();
        assert!(
            query
                .select(&data, &context)
                .contains(&PrimitiveRef::Relation(20))
        );
        data.relations
            .get_mut(&20)
            .unwrap()
            .tags
            .put("plant:source", "solar");
        assert!(
            !query
                .select(&data, &context)
                .contains(&PrimitiveRef::Relation(20))
        );
    }

    #[test]
    fn mapcss_terms_reuse_the_selector_engine() {
        // A base selector, an attribute, a pseudo-class and a combination.
        expect("mapcss:\"way[building]\"", &["w12"]);
        expect("[type=multipolygon]", &["r20"]);
        expect("[*:closed]", &["w12", "r20", "r21"]);
        expect("[way][highway][.unused]", &[]);
        expect("[way][highway][!.unused]", &["w11"]);
        // A zoom range is ignored in a search (zoom-independent).
        expect("[way|z19][highway=residential]", &["w11"]);
        // Parse errors are explicit instead of silently matching nothing.
        for expression in ["[way", "[]", "mapcss:\"[\"", "mapcss:\"way>\""] {
            assert!(
                SearchQuery::parse(expression).is_err(),
                "{expression:?} should not parse"
            );
        }
    }

    #[test]
    fn selection_and_modified_use_the_context_and_the_data() {
        let mut data = data();
        data.ways.get_mut(&11).unwrap().modified = true;
        let selected = [PrimitiveRef::Node(2), PrimitiveRef::Way(11)];
        let context = SearchContext {
            selected: &selected,
            ..context()
        };
        let query = SearchQuery::parse("selected").unwrap();
        assert_eq!(
            query.select(&data, &context),
            vec![PrimitiveRef::Node(2), PrimitiveRef::Way(11)]
        );
        assert!(query.matches(&data, PrimitiveRef::Node(2), &context));
        assert!(!query.matches(&data, PrimitiveRef::Node(1), &context));
        let query = SearchQuery::parse("modified").unwrap();
        assert_eq!(query.select(&data, &context), vec![PrimitiveRef::Way(11)]);
        let query = SearchQuery::parse("type:node selected").unwrap();
        assert_eq!(query.select(&data, &context), vec![PrimitiveRef::Node(2)]);
    }

    #[test]
    fn role_matches_relation_members() {
        expect("role:outer", &["w10"]);
        expect("role:subarea", &["r20"]);
        expect("role:label", &["n2"]);
    }

    #[test]
    fn parse_errors_carry_a_position() {
        let cases = [
            "(",
            "type:area",
            "id:x",
            "name~\"[\"",
            "name~",
            ")",
            "(name",
            "name=A )",
            "preset:",
            "preset:NoSuchPreset",
            "preset:Parking",
            "mapcss:",
            "mapcss:\"[\"",
            "[way",
        ];
        for expression in cases {
            let error = match SearchQuery::parse(expression) {
                Ok(_) => panic!("{expression:?} should not parse"),
                Err(error) => error,
            };
            assert!(
                !error.message.is_empty(),
                "{expression:?} has an empty message"
            );
            assert!(
                error.position <= expression.chars().count(),
                "{expression:?} position {} is past the end",
                error.position
            );
            assert!(
                error.to_string().contains("at character"),
                "{expression:?} display lacks the position: {error}"
            );
        }
    }

    #[test]
    fn empty_expression_matches_everything() {
        let data = data();
        let context = context();
        let query = SearchQuery::parse("").unwrap();
        assert_eq!(query.select(&data, &context).len(), 9);
    }

    #[test]
    fn deleted_primitives_never_match() {
        let mut data = data();
        data.nodes.get_mut(&2).unwrap().deleted = true;
        let context = context();
        let query = SearchQuery::parse("type:node").unwrap();
        assert_eq!(
            query.select(&data, &context),
            vec![
                PrimitiveRef::Node(1),
                PrimitiveRef::Node(3),
                PrimitiveRef::Node(4)
            ]
        );
    }

    #[test]
    fn range_text_parses_open_and_closed_ranges() {
        assert_eq!(parse_range_text("3"), Some((3, 3)));
        assert_eq!(parse_range_text("1-5"), Some((1, 5)));
        assert_eq!(parse_range_text("5-1"), Some((1, 5)));
        assert_eq!(parse_range_text("3-"), Some((3, i64::MAX)));
        assert_eq!(parse_range_text("-3"), Some((0, 3)));
        assert_eq!(parse_range_text("x"), None);
    }

    #[test]
    fn result_helpers_count_and_label() {
        let data = data();
        let results = vec![
            PrimitiveRef::Node(1),
            PrimitiveRef::Way(11),
            PrimitiveRef::Relation(20),
            PrimitiveRef::Way(12),
        ];
        assert_eq!(result_counts(&results), (1, 2, 1));
        assert_eq!(result_row(&data, PrimitiveRef::Node(1)), "Node 1 · A");
        assert_eq!(result_row(&data, PrimitiveRef::Way(10)), "Way 10");
    }
}
