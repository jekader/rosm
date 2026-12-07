//! Manual port of JOSM's `data/osm/search` unit (`SearchCompiler`, `PushbackTokenizer`,
//! `SearchMode`, `SearchSetting`, `SearchParseError`).
//!
//! The bridged crate `rust/search-rs` covers the one `public static` export with a portable
//! signature (`buildSearchStringForTag`). The search compiler itself is an object graph over
//! `OsmPrimitive` (`Match` subclasses, a tokenizer, presets and MapCSS), so it is ported here by
//! hand (ADR-014), on top of the headless OSM model in [`crate::osm`], and wired into the preset
//! role expressions of the validator ([`crate::validate::presets`]).
//!
//! Ported faithfully: the tokenizer (including numeric ranges and quoted/escaped text), the
//! expression parser (implicit AND, `OR`/`XOR`, `-`/NOT, parentheses), every tag-based match
//! (`any`, `key=value`, `key~value`, `key=value` exact modes, `<`/`>` comparisons, `key?`),
//! boolean combinators, `type:`, `id:`, `version:`, `changeset:`, `nodes:`, `ways:`, `members:`,
//! `tags:`, `role:`, `hasRole:`, `nth:`/`nth%:`, `parent()`, `child()`, `closed`, `new`,
//! `modified`, `deleted`, `selected`, `incomplete`, `untagged` and `inDownloadedArea`.
//!
//! `timestamp:` ranges use the fixed layouts of JOSM's `DateUtils.parseInstant` (the
//! locale-dependent fallback and the `ZonedDateTime.parse` slow path are not ported);
//! `wayLength:` uses `Way.getLength()` (great-circle distances); `areaSize:` uses
//! `Geometry.computeArea` for closed ways and multipolygon relations (the area path of
//! JOSM's `Multipolygon` lives in [`crate::multipolygon`]), measured in EPSG:54008 (World
//! Sinusoidal, now ported) with fields from the model. Not ported: `preset:` (the preset
//! index lives above this module) and
//! MapCSS search. Those expressions come back as a parse error, which callers treat as
//! "unconstrained", exactly like the subset parser this replaces. Java's `Pattern.CANON_EQ`
//! and `Normalizer.Form.NFC` have no direct Rust equivalent here; regexes are compiled with
//! DOTALL and optional case-insensitivity, and text is compared as-is.

use std::cmp::Ordering;
use std::fmt;

use fancy_regex::Regex;

use crate::osm::{DataSet, Node, Relation, Tags, Way};
use crate::validate::mapcss::expr::alphanum_cmp;
use crate::validate::{is_tagged, osm_boolean};

// ---------------------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------------------

/// `SearchParseError`: a search expression could not be parsed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchParseError(pub String);

impl SearchParseError {
    fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl fmt::Display for SearchParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for SearchParseError {}

// ---------------------------------------------------------------------------------------
// PushbackTokenizer
// ---------------------------------------------------------------------------------------

/// `PushbackTokenizer.Token`: the token types the search string is split into.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Token {
    Not,
    Or,
    Xor,
    LeftParent,
    RightParent,
    Colon,
    Equals,
    Tilde,
    Key,
    QuestionMark,
    Eof,
    LessThan,
    GreaterThan,
}

impl Token {
    fn name(self) -> &'static str {
        match self {
            Token::Not => "<not>",
            Token::Or => "<or>",
            Token::Xor => "<xor>",
            Token::LeftParent => "<left parent>",
            Token::RightParent => "<right parent>",
            Token::Colon => "<colon>",
            Token::Equals => "<equals>",
            Token::Tilde => "<tilde>",
            Token::Key => "<key>",
            Token::QuestionMark => "<question mark>",
            Token::Eof => "<end-of-file>",
            Token::LessThan => "<less-than>",
            Token::GreaterThan => "<greater-than>",
        }
    }
}

impl fmt::Display for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// `PushbackTokenizer.Range`: an inclusive range of numbers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Range {
    pub start: i64,
    pub end: i64,
}

impl fmt::Display for Range {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Range [start={}, end={}]", self.start, self.end)
    }
}

/// Port of `PushbackTokenizer`: splits a search string into tokens, with one token of
/// pushback.
#[derive(Clone, Debug)]
pub struct PushbackTokenizer {
    text: Vec<char>,
    pos: usize,
    current_token: Option<Token>,
    current_text: Option<String>,
    current_number: Option<i64>,
    current_range: Option<i64>,
    /// The current character as Java's `Reader.read()`: a code point, or -1 at the end.
    c: i32,
    is_range: bool,
}

impl PushbackTokenizer {
    pub fn new(search: &str) -> Self {
        let mut tokenizer = Self {
            text: search.chars().collect(),
            pos: 0,
            current_token: None,
            current_text: None,
            current_number: None,
            current_range: None,
            c: -1,
            is_range: false,
        };
        tokenizer.get_char();
        tokenizer
    }

    fn get_char(&mut self) {
        self.c = match self.text.get(self.pos) {
            Some(&c) => {
                self.pos += 1;
                c as i32
            }
            None => -1,
        };
    }

    fn current_char(&self) -> Option<char> {
        if self.c < 0 {
            None
        } else {
            char::from_u32(self.c as u32)
        }
    }

    fn get_string(&mut self, quoted: bool) -> String {
        let mut s = String::new();
        let mut escape = false;
        while let Some(c) = self.current_char() {
            let special = if quoted {
                c == '"'
            } else {
                matches!(
                    c,
                    '"' | ':' | '(' | ')' | '|' | '^' | '=' | '~' | '?' | '<' | '>'
                )
            };
            if !(escape || (!special && (quoted || !c.is_whitespace()))) {
                break;
            }
            if c == '\\' && !escape {
                escape = true;
            } else {
                s.push(c);
                escape = false;
            }
            self.get_char();
        }
        s
    }

    /// The next token in the stream. `and` and `&` are implicit and skipped.
    pub fn next_token(&mut self) -> Token {
        if let Some(token) = self.current_token.take() {
            return token;
        }
        while self.current_char().is_some_and(char::is_whitespace) {
            self.get_char();
        }
        match self.current_char() {
            None => {
                self.get_char();
                Token::Eof
            }
            Some(':') => {
                self.get_char();
                Token::Colon
            }
            Some('=') => {
                self.get_char();
                Token::Equals
            }
            Some('~') => {
                self.get_char();
                Token::Tilde
            }
            Some('<') => {
                self.get_char();
                Token::LessThan
            }
            Some('>') => {
                self.get_char();
                Token::GreaterThan
            }
            Some('(') => {
                self.get_char();
                Token::LeftParent
            }
            Some(')') => {
                self.get_char();
                Token::RightParent
            }
            Some('|') => {
                self.get_char();
                Token::Or
            }
            Some('^') => {
                self.get_char();
                Token::Xor
            }
            Some('&') => {
                self.get_char();
                self.next_token()
            }
            Some('?') => {
                self.get_char();
                Token::QuestionMark
            }
            Some('"') => {
                self.get_char();
                self.current_text = Some(self.get_string(true));
                self.get_char();
                Token::Key
            }
            Some(_) => {
                let mut prefix = "";
                if self.current_char() == Some('-') {
                    self.get_char();
                    if !self.current_char().is_some_and(|c| c.is_ascii_digit()) {
                        return Token::Not;
                    }
                    prefix = "-";
                }
                let text = format!("{prefix}{}", self.get_string(false));
                if text.eq_ignore_ascii_case("or") {
                    self.current_text = Some(text);
                    return Token::Or;
                } else if text.eq_ignore_ascii_case("xor") {
                    self.current_text = Some(text);
                    return Token::Xor;
                } else if text.eq_ignore_ascii_case("and") {
                    return self.next_token();
                }
                self.current_number = text.parse::<i64>().ok();
                let pos = text
                    .char_indices()
                    .find(|&(i, c)| i >= 1 && c == '-')
                    .map(|(i, _)| i);
                self.is_range = pos.is_some();
                if let Some(pos) = pos {
                    self.current_number = text[..pos].parse::<i64>().ok();
                    self.current_range = text[pos + 1..].parse::<i64>().ok();
                } else {
                    self.current_range = None;
                }
                self.current_text = Some(text);
                Token::Key
            }
        }
    }

    pub fn read_if_equal(&mut self, token: Token) -> bool {
        let next = self.next_token();
        if next == token {
            true
        } else {
            self.current_token = Some(next);
            false
        }
    }

    /// Reads the next token and returns its text when it is a key, else pushes it back.
    pub fn read_text_or_number(&mut self) -> Option<String> {
        let next = self.next_token();
        if next == Token::Key {
            self.current_text.clone()
        } else {
            self.current_token = Some(next);
            None
        }
    }

    pub fn read_number(&mut self, error_message: &str) -> Result<i64, SearchParseError> {
        if self.next_token() == Token::Key
            && let Some(number) = self.current_number
        {
            return Ok(number);
        }
        Err(SearchParseError::new(error_message))
    }

    pub fn read_range(&mut self, error_message: &str) -> Result<Range, SearchParseError> {
        if self.next_token() != Token::Key
            || (self.current_number.is_none() && self.current_range.is_none())
        {
            return Err(SearchParseError::new(error_message));
        }
        if !self.is_range && self.current_number.is_some() {
            let number = self.current_number.unwrap_or(0);
            return if number >= 0 {
                Ok(Range {
                    start: number,
                    end: number,
                })
            } else {
                Ok(Range {
                    start: 0,
                    end: number.abs(),
                })
            };
        } else if self.is_range && self.current_range.is_none() {
            return Ok(Range {
                start: self.current_number.unwrap_or(0),
                end: i64::MAX,
            });
        } else if self.current_number.is_some() && self.current_range.is_some() {
            return Ok(Range {
                start: self.current_number.unwrap_or(0),
                end: self.current_range.unwrap_or(0),
            });
        }
        Err(SearchParseError::new(error_message))
    }

    pub fn get_text(&self) -> Option<&str> {
        self.current_text.as_deref()
    }
}

// ---------------------------------------------------------------------------------------
// SearchMode / SearchSetting
// ---------------------------------------------------------------------------------------

/// `SearchMode`: what a search does with its result.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum SearchMode {
    #[default]
    Replace,
    Add,
    Remove,
    InSelection,
}

impl SearchMode {
    pub fn code(self) -> char {
        match self {
            SearchMode::Replace => 'R',
            SearchMode::Add => 'A',
            SearchMode::Remove => 'D',
            SearchMode::InSelection => 'S',
        }
    }

    pub fn from_code(code: char) -> Option<Self> {
        match code {
            'R' => Some(SearchMode::Replace),
            'A' => Some(SearchMode::Add),
            'D' => Some(SearchMode::Remove),
            'S' => Some(SearchMode::InSelection),
            _ => None,
        }
    }
}

/// `SearchSetting`: the search text plus its flags.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchSetting {
    pub text: String,
    pub mode: SearchMode,
    pub case_sensitive: bool,
    pub regex_search: bool,
    pub map_css_search: bool,
    pub all_elements: bool,
}

impl Default for SearchSetting {
    fn default() -> Self {
        Self {
            text: String::new(),
            mode: SearchMode::Replace,
            case_sensitive: false,
            regex_search: false,
            map_css_search: false,
            all_elements: false,
        }
    }
}

impl SearchSetting {
    /// `SearchSetting.readFromString`: `[R|A|D|S][C|R|A|M]* text`.
    pub fn read_from_string(s: &str) -> Option<Self> {
        if s.is_empty() {
            return None;
        }
        let chars: Vec<char> = s.chars().collect();
        let mut result = Self::default();
        let mut index = 1;
        result.mode = SearchMode::from_code(chars[0]).unwrap_or_else(|| {
            index = 0;
            SearchMode::Replace
        });
        while index < chars.len() {
            match chars[index] {
                'C' => result.case_sensitive = true,
                'R' => result.regex_search = true,
                'A' => result.all_elements = true,
                'M' => result.map_css_search = true,
                ' ' => break,
                _ => break,
            }
            index += 1;
        }
        if index < chars.len() && chars[index] == ' ' {
            index += 1;
        }
        result.text = chars[index..].iter().collect();
        Some(result)
    }

    /// `SearchSetting.fromString`: defaults everywhere, only the text set.
    pub fn from_string(s: &str) -> Option<Self> {
        if s.is_empty() {
            return None;
        }
        Some(Self {
            text: s.to_string(),
            ..Self::default()
        })
    }

    /// `SearchSetting.writeToString`.
    pub fn write_to_string(&self) -> String {
        if self.text.is_empty() {
            return String::new();
        }
        let mut result = String::new();
        result.push(self.mode.code());
        if self.case_sensitive {
            result.push('C');
        }
        if self.regex_search {
            result.push('R');
        }
        if self.map_css_search {
            result.push('M');
        }
        if self.all_elements {
            result.push('A');
        }
        result.push(' ');
        result.push_str(&self.text);
        result
    }
}

// ---------------------------------------------------------------------------------------
// Primitive view
// ---------------------------------------------------------------------------------------

/// The primitive type (`OsmPrimitiveType`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PrimitiveType {
    Node,
    Way,
    Relation,
}

impl PrimitiveType {
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "node" => Some(PrimitiveType::Node),
            "way" => Some(PrimitiveType::Way),
            "relation" => Some(PrimitiveType::Relation),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            PrimitiveType::Node => "node",
            PrimitiveType::Way => "way",
            PrimitiveType::Relation => "relation",
        }
    }
}

/// The metadata the search criteria can look at, filled from the model where it exists.
#[derive(Clone, Debug, Default)]
pub struct PrimitiveMeta<'a> {
    pub user: Option<&'a str>,
    pub timestamp: Option<&'a str>,
    pub version: u32,
    pub changeset: i64,
    pub new: bool,
    pub modified: bool,
    pub deleted: bool,
    pub selected: bool,
    pub incomplete: bool,
}

/// A borrowed primitive, of any type, with the views the search needs.
#[derive(Clone, Debug)]
pub struct PrimitiveRef<'a> {
    pub kind: PrimitiveType,
    pub id: i64,
    pub tags: &'a Tags,
    pub meta: PrimitiveMeta<'a>,
    /// Way node ids.
    pub nodes: Option<&'a [i64]>,
    /// Relation members as (type, id, role).
    pub members: Option<&'a [(String, i64, String)]>,
    pub lat: Option<f64>,
    pub lon: Option<f64>,
}

impl<'a> PrimitiveRef<'a> {
    pub fn node(node: &'a Node) -> Self {
        Self {
            kind: PrimitiveType::Node,
            id: node.id,
            tags: &node.tags,
            meta: PrimitiveMeta {
                new: node.id <= 0,
                ..PrimitiveMeta::default()
            },
            nodes: None,
            members: None,
            lat: Some(node.lat),
            lon: Some(node.lon),
        }
    }

    pub fn way(way: &'a Way) -> Self {
        Self {
            kind: PrimitiveType::Way,
            id: way.id,
            tags: &way.tags,
            meta: PrimitiveMeta {
                new: way.id <= 0,
                ..PrimitiveMeta::default()
            },
            nodes: Some(&way.nodes),
            members: None,
            lat: None,
            lon: None,
        }
    }

    pub fn relation(relation: &'a Relation) -> Self {
        Self {
            kind: PrimitiveType::Relation,
            id: relation.id,
            tags: &relation.tags,
            meta: PrimitiveMeta {
                new: relation.id <= 0,
                ..PrimitiveMeta::default()
            },
            nodes: None,
            members: Some(&relation.members),
            lat: None,
            lon: None,
        }
    }
}

fn resolve<'a>(data_set: &'a DataSet, kind: PrimitiveType, id: i64) -> Option<PrimitiveRef<'a>> {
    match kind {
        PrimitiveType::Node => data_set.node(id).map(PrimitiveRef::node),
        PrimitiveType::Way => data_set.way(id).map(PrimitiveRef::way),
        PrimitiveType::Relation => data_set.relation(id).map(PrimitiveRef::relation),
    }
}

/// `OsmPrimitive.getReferrers()`: the ways and relations referencing the primitive.
fn referrers<'a>(data_set: &'a DataSet, primitive: &PrimitiveRef<'_>) -> Vec<PrimitiveRef<'a>> {
    let mut result = Vec::new();
    if primitive.kind == PrimitiveType::Node {
        for way in &data_set.ways {
            if way.nodes.contains(&primitive.id) {
                result.push(PrimitiveRef::way(way));
            }
        }
    }
    for relation in &data_set.relations {
        if relation
            .members
            .iter()
            .any(|(kind, id, _)| kind == primitive.kind.name() && *id == primitive.id)
        {
            result.push(PrimitiveRef::relation(relation));
        }
    }
    result
}

// ---------------------------------------------------------------------------------------
// Regex helpers
// ---------------------------------------------------------------------------------------

/// Java's `Pattern` flags: DOTALL plus CASE_INSENSITIVE/UNICODE_CASE unless case-sensitive.
/// `CANON_EQ` has no Rust equivalent and is not applied.
fn compile_pattern(pattern: &str, case_sensitive: bool) -> Result<Regex, SearchParseError> {
    let wrapped = format!("(?s){pattern}");
    fancy_regex::RegexBuilder::new(&wrapped)
        .case_insensitive(!case_sensitive)
        .build()
        .map_err(|e| {
            SearchParseError::new(format!(
                "The regex \"{pattern}\" had a parse error, full error:\n\n{e}"
            ))
        })
}

/// `Matcher.find()`: a match anywhere in the text.
fn regex_find(regex: &Regex, text: &str) -> bool {
    regex.is_match(text).unwrap_or(false)
}

/// `Matcher.matches()`: the whole text has to match.
fn regex_matches(regex: &Regex, text: &str) -> bool {
    match regex.find(text) {
        Ok(Some(m)) => m.start() == 0 && m.end() == text.len(),
        _ => false,
    }
}

// ---------------------------------------------------------------------------------------
// Match tree
// ---------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ExactMode {
    Any,
    AnyKey,
    AnyValue,
    Exact,
    None,
    MissingKey,
    AnyKeyRegexp,
    AnyValueRegexp,
    ExactRegexp,
    MissingKeyRegexp,
}

#[derive(Clone, Debug)]
pub(crate) struct ExactKeyValue {
    key: String,
    value: String,
    key_pattern: Option<Regex>,
    value_pattern: Option<Regex>,
    mode: ExactMode,
}

impl ExactKeyValue {
    fn new(
        regexp: bool,
        case_sensitive: bool,
        key: String,
        value: Option<String>,
    ) -> Result<Self, SearchParseError> {
        if key.is_empty() {
            return Err(SearchParseError::new(
                "Key cannot be empty when tag operator is used. Sample use: key=value",
            ));
        }
        let value = value.unwrap_or_default();
        let mode = if value.is_empty() && key == "*" {
            ExactMode::None
        } else if value.is_empty() {
            if regexp {
                ExactMode::MissingKeyRegexp
            } else {
                ExactMode::MissingKey
            }
        } else if key == "*" && value == "*" {
            ExactMode::Any
        } else if key == "*" {
            if regexp {
                ExactMode::AnyKeyRegexp
            } else {
                ExactMode::AnyKey
            }
        } else if value == "*" {
            if regexp {
                ExactMode::AnyValueRegexp
            } else {
                ExactMode::AnyValue
            }
        } else if regexp {
            ExactMode::ExactRegexp
        } else {
            ExactMode::Exact
        };
        let key_pattern = if regexp && !key.is_empty() && key != "*" {
            Some(compile_pattern(&key, case_sensitive)?)
        } else {
            None
        };
        let value_pattern = if regexp && !value.is_empty() && value != "*" {
            Some(compile_pattern(&value, case_sensitive)?)
        } else {
            None
        };
        Ok(Self {
            key,
            value,
            key_pattern,
            value_pattern,
            mode,
        })
    }

    fn matches(&self, tags: &Tags) -> bool {
        if tags.is_empty() {
            return self.mode == ExactMode::None;
        }
        match self.mode {
            ExactMode::None => false,
            ExactMode::MissingKey => !tags.get(&self.key).is_some_and(|value| !value.is_empty()),
            ExactMode::Any => true,
            ExactMode::AnyValue => tags.contains_key(&self.key),
            ExactMode::AnyKey => tags.iter().any(|(_, v)| v == self.value),
            ExactMode::Exact => tags.get(&self.key) == Some(self.value.as_str()),
            ExactMode::AnyKeyRegexp => self
                .value_pattern
                .as_ref()
                .is_some_and(|pattern| tags.iter().any(|(_, v)| regex_matches(pattern, v))),
            ExactMode::AnyValueRegexp | ExactMode::ExactRegexp => {
                self.key_pattern.as_ref().is_some_and(|key_pattern| {
                    tags.iter().any(|(k, v)| {
                        regex_matches(key_pattern, k)
                            && (self.mode == ExactMode::AnyValueRegexp
                                || self
                                    .value_pattern
                                    .as_ref()
                                    .is_some_and(|value_pattern| regex_matches(value_pattern, v)))
                    })
                })
            }
            ExactMode::MissingKeyRegexp => self.key_pattern.as_ref().is_some_and(|key_pattern| {
                tags.iter().all(|(k, _)| !regex_matches(key_pattern, k))
            }),
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct KeyValueMatch {
    key: String,
    value: String,
    key_pattern: Option<Regex>,
    value_pattern: Option<Regex>,
    case_sensitive: bool,
}

impl KeyValueMatch {
    fn new(
        key: String,
        value: String,
        regex_search: bool,
        case_sensitive: bool,
    ) -> Result<Self, SearchParseError> {
        let (key_pattern, value_pattern) = if regex_search {
            (
                Some(compile_pattern(&key, case_sensitive)?),
                Some(compile_pattern(&value, case_sensitive)?),
            )
        } else {
            (None, None)
        };
        Ok(Self {
            key,
            value,
            key_pattern,
            value_pattern,
            case_sensitive,
        })
    }

    fn matches(&self, tags: &Tags, instant: Option<&str>) -> bool {
        if let (Some(key_pattern), Some(value_pattern)) = (&self.key_pattern, &self.value_pattern) {
            if tags.is_empty() {
                return false;
            }
            return tags
                .iter()
                .any(|(k, v)| regex_find(key_pattern, k) && regex_find(value_pattern, v));
        }
        let mut mv = if self.key == "timestamp" && instant.is_some() {
            instant.map(str::to_string)
        } else {
            tags.get(&self.key).map(str::to_string)
        };
        if !self.case_sensitive && mv.is_none() {
            let wanted = self.key.to_lowercase();
            mv = tags
                .iter()
                .find(|(k, _)| k.to_lowercase() == wanted)
                .map(|(_, v)| v.to_string());
        }
        let Some(mv) = mv else {
            return false;
        };
        if self.case_sensitive {
            mv.contains(&self.value)
        } else {
            mv.to_lowercase().contains(&self.value.to_lowercase())
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct AnyMatch {
    search: String,
    search_regex: Option<Regex>,
    case_sensitive: bool,
}

impl AnyMatch {
    fn new(
        search: &str,
        regex_search: bool,
        case_sensitive: bool,
    ) -> Result<Self, SearchParseError> {
        if regex_search {
            Ok(Self {
                search: search.to_string(),
                search_regex: Some(compile_pattern(search, case_sensitive)?),
                case_sensitive,
            })
        } else if case_sensitive {
            Ok(Self {
                search: search.to_string(),
                search_regex: None,
                case_sensitive,
            })
        } else {
            Ok(Self {
                search: search.to_lowercase(),
                search_regex: None,
                case_sensitive,
            })
        }
    }

    fn matches(&self, tags: &Tags) -> bool {
        if tags.is_empty() {
            return self.search.is_empty();
        }
        for (key, value) in tags.iter() {
            if let Some(regex) = &self.search_regex {
                if regex_find(regex, key) || regex_find(regex, value) {
                    return true;
                }
            } else {
                let (key, value) = if self.case_sensitive {
                    (key.to_string(), value.to_string())
                } else {
                    (key.to_lowercase(), value.to_lowercase())
                };
                if key.contains(&self.search) || value.contains(&self.search) {
                    return true;
                }
            }
        }
        false
    }
}

#[derive(Clone, Debug)]
pub(crate) struct ValueComparisonMatch {
    key: String,
    reference_value: Option<String>,
    reference_number: Option<f64>,
    compare_mode: i32,
}

/// Java's `Double.compare`: NaN sorts above everything and -0.0 below 0.0.
fn java_double_compare(a: f64, b: f64) -> Ordering {
    if a < b {
        Ordering::Less
    } else if a > b {
        Ordering::Greater
    } else if a.is_nan() && b.is_nan() {
        Ordering::Equal
    } else {
        (a.to_bits() as i64).cmp(&(b.to_bits() as i64))
    }
}

fn is_iso8601(text: &str) -> bool {
    let parts: Vec<&str> = text.split('-').collect();
    parts.len() == 3
        && parts
            .iter()
            .all(|part| !part.is_empty() && part.chars().all(|c| c.is_ascii_digit()))
}

impl ValueComparisonMatch {
    fn new(key: String, reference_value: Option<String>, compare_mode: i32) -> Self {
        let reference_number = reference_value
            .as_deref()
            .and_then(|value| value.parse::<f64>().ok());
        Self {
            key,
            reference_value,
            reference_number,
            compare_mode,
        }
    }

    fn matches(&self, tags: &Tags) -> bool {
        let Some(current) = tags.get(&self.key) else {
            return false;
        };
        let reference = self.reference_value.as_deref().unwrap_or("");
        let result = if is_iso8601(current) || is_iso8601(reference) {
            current.cmp(reference)
        } else if let Some(number) = self.reference_number {
            match current.parse::<f64>() {
                Ok(value) => java_double_compare(value, number),
                Err(_) => return false,
            }
        } else {
            alphanum_cmp(current, reference)
        };
        if self.compare_mode < 0 {
            result == Ordering::Less
        } else if self.compare_mode > 0 {
            result == Ordering::Greater
        } else {
            result == Ordering::Equal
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
    Members,
    Tags,
    WayLength,
    AreaSize,
}

impl RangeKind {
    fn name(self) -> &'static str {
        match self {
            RangeKind::Id => "id",
            RangeKind::Version => "version",
            RangeKind::Changeset => "changeset",
            RangeKind::Nodes => "nodes",
            RangeKind::Ways => "ways",
            RangeKind::Members => "members",
            RangeKind::Tags => "tags",
            RangeKind::WayLength => "waylength",
            RangeKind::AreaSize => "areasize",
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct RangeMatch {
    kind: RangeKind,
    min: i64,
    max: i64,
}

impl RangeMatch {
    fn new(kind: RangeKind, range: Range) -> Self {
        Self {
            kind,
            min: range.start.min(range.end),
            max: range.start.max(range.end),
        }
    }
}

/// A compiled search expression (`SearchCompiler.Match`).
#[derive(Clone, Debug)]
pub enum Match {
    Always,
    Not(Box<Match>),
    And(Box<Match>, Box<Match>),
    Or(Box<Match>, Box<Match>),
    Xor(Box<Match>, Box<Match>),
    Any(AnyMatch),
    KeyValue(KeyValueMatch),
    ExactKeyValue(ExactKeyValue),
    ValueComparison(ValueComparisonMatch),
    Boolean { key: String, default_value: bool },
    Type(PrimitiveType),
    User(Option<String>),
    Role(String),
    HasRole(Option<String>),
    Nth { nth: i32, modulo: bool },
    Range(RangeMatch),
    TimestampRange { min: i64, max: i64 },
    Parent(Box<Match>),
    Child(Box<Match>),
    Modified,
    Deleted,
    Selected,
    Incomplete,
    Untagged,
    Closed,
    New,
    InDataSourceArea { all: bool },
}

impl Match {
    fn binary(lhs: Match, rhs: Match) -> Match {
        Match::And(Box::new(lhs), Box::new(rhs))
    }

    fn validate(self) -> Result<Match, SearchParseError> {
        match &self {
            Match::ValueComparison(comparison) if comparison.reference_value.is_none() => {
                let reference_type = match comparison.compare_mode {
                    1 => ">",
                    -1 => "<",
                    _ => "<unknown>",
                };
                Err(SearchParseError::new(format!(
                    "Reference value for ''{reference_type}'' expected"
                )))
            }
            _ => Ok(self),
        }
    }

    /// `Match.match(Tagged)` for a plain tag map: only the tag-based criteria can match.
    pub fn matches_tags(&self, tags: &Tags) -> bool {
        match self {
            Match::Always => true,
            Match::Not(inner) => !inner.matches_tags(tags),
            Match::And(lhs, rhs) => lhs.matches_tags(tags) && rhs.matches_tags(tags),
            Match::Or(lhs, rhs) => lhs.matches_tags(tags) || rhs.matches_tags(tags),
            Match::Xor(lhs, rhs) => lhs.matches_tags(tags) != rhs.matches_tags(tags),
            Match::Any(any) => any.matches(tags),
            Match::KeyValue(key_value) => key_value.matches(tags, None),
            Match::ExactKeyValue(exact) => exact.matches(tags),
            Match::ValueComparison(comparison) => comparison.matches(tags),
            Match::Boolean { key, default_value } => tags
                .get(key)
                .and_then(search_osm_boolean)
                .unwrap_or(*default_value),
            _ => false,
        }
    }

    /// `Match.match(OsmPrimitive)` against a primitive of the headless data set.
    pub fn matches(&self, primitive: &PrimitiveRef<'_>, data_set: &DataSet) -> bool {
        match self {
            Match::Always => true,
            Match::Not(inner) => !inner.matches(primitive, data_set),
            Match::And(lhs, rhs) => {
                lhs.matches(primitive, data_set) && rhs.matches(primitive, data_set)
            }
            Match::Or(lhs, rhs) => {
                lhs.matches(primitive, data_set) || rhs.matches(primitive, data_set)
            }
            Match::Xor(lhs, rhs) => {
                lhs.matches(primitive, data_set) != rhs.matches(primitive, data_set)
            }
            Match::Any(any) => any.matches(primitive.tags),
            Match::KeyValue(key_value) => {
                key_value.matches(primitive.tags, primitive.meta.timestamp)
            }
            Match::ExactKeyValue(exact) => exact.matches(primitive.tags),
            Match::ValueComparison(comparison) => comparison.matches(primitive.tags),
            Match::Boolean { key, default_value } => primitive
                .tags
                .get(key)
                .and_then(search_osm_boolean)
                .unwrap_or(*default_value),
            Match::Type(wanted) => primitive.kind == *wanted,
            Match::User(user) => match primitive.meta.user {
                None => user.is_none(),
                Some(name) => user.as_deref() == Some(name),
            },
            Match::Role(role) => referrers(data_set, primitive)
                .iter()
                .filter(|referrer| {
                    referrer.kind == PrimitiveType::Relation
                        && !referrer.meta.deleted
                        && !referrer.meta.incomplete
                })
                .any(|referrer| {
                    referrer
                        .members
                        .unwrap_or(&[])
                        .iter()
                        .any(|(kind, id, member_role)| {
                            kind == primitive.kind.name()
                                && *id == primitive.id
                                && member_role == role
                        })
                }),
            Match::HasRole(role) => {
                primitive.kind == PrimitiveType::Relation
                    && role.as_deref().is_some_and(|role| {
                        primitive
                            .members
                            .unwrap_or(&[])
                            .iter()
                            .any(|(_, _, member_role)| member_role == role)
                    })
            }
            Match::Nth { nth, modulo } => {
                let nth = i64::from(*nth);
                for referrer in referrers(data_set, primitive) {
                    let (index, max_index) = match referrer.kind {
                        PrimitiveType::Way => {
                            let nodes = referrer.nodes.unwrap_or(&[]);
                            let index = nodes
                                .iter()
                                .position(|&id| id == primitive.id)
                                .map_or(-1, |i| i as i64);
                            (index, nodes.len() as i64)
                        }
                        PrimitiveType::Relation => {
                            let members = referrer.members.unwrap_or(&[]);
                            let index = members
                                .iter()
                                .position(|(kind, id, _)| {
                                    kind == primitive.kind.name() && *id == primitive.id
                                })
                                .map_or(-1, |i| i as i64);
                            (index, members.len() as i64)
                        }
                        PrimitiveType::Node => continue,
                    };
                    if nth < 0 && index - max_index == nth {
                        return true;
                    }
                    if index == nth || (*modulo && nth != 0 && index % nth == 0) {
                        return true;
                    }
                }
                false
            }
            Match::Range(range) => range_number(range.kind, primitive, data_set)
                .is_some_and(|number| number >= range.min && number <= range.max),
            Match::TimestampRange { min, max } => {
                let instant = primitive
                    .meta
                    .timestamp
                    .and_then(parse_instant_millis)
                    .unwrap_or(0);
                instant >= *min && instant <= *max
            }
            Match::Parent(inner) => match primitive.kind {
                PrimitiveType::Way => primitive.nodes.unwrap_or(&[]).iter().any(|id| {
                    data_set
                        .node(*id)
                        .is_some_and(|node| inner.matches(&PrimitiveRef::node(node), data_set))
                }),
                PrimitiveType::Relation => {
                    primitive
                        .members
                        .unwrap_or(&[])
                        .iter()
                        .any(|(kind, id, _)| {
                            PrimitiveType::from_name(kind)
                                .and_then(|kind| resolve(data_set, kind, *id))
                                .is_some_and(|member| inner.matches(&member, data_set))
                        })
                }
                PrimitiveType::Node => false,
            },
            Match::Child(inner) => referrers(data_set, primitive)
                .iter()
                .any(|referrer| inner.matches(referrer, data_set)),
            Match::Modified => primitive.meta.modified || primitive.meta.new,
            Match::Deleted => primitive.meta.deleted,
            Match::Selected => primitive.meta.selected,
            Match::Incomplete => primitive.meta.incomplete,
            Match::Untagged => !is_tagged(primitive.tags) && !primitive.meta.incomplete,
            Match::Closed => {
                primitive.kind == PrimitiveType::Way && {
                    let nodes = primitive.nodes.unwrap_or(&[]);
                    nodes.len() >= 3 && nodes.first() == nodes.last()
                }
            }
            Match::New => primitive.meta.new,
            Match::InDataSourceArea { all } => in_data_source_area(primitive, data_set, *all),
        }
    }
}

/// `OsmUtils.getOsmBoolean`: case-insensitive, and it knows `on`/`off` too.
fn search_osm_boolean(value: &str) -> Option<bool> {
    let lower = value.to_lowercase();
    match lower.as_str() {
        "on" => Some(true),
        "off" => Some(false),
        other => osm_boolean(other),
    }
}

fn range_number(kind: RangeKind, primitive: &PrimitiveRef<'_>, data_set: &DataSet) -> Option<i64> {
    match kind {
        RangeKind::Id => Some(if primitive.meta.new { 0 } else { primitive.id }),
        RangeKind::Version => Some(i64::from(primitive.meta.version)),
        RangeKind::Changeset => Some(primitive.meta.changeset),
        RangeKind::Nodes => match primitive.kind {
            PrimitiveType::Way => {
                let nodes = primitive.nodes.unwrap_or(&[]);
                let closed = nodes.len() > 1 && nodes.first() == nodes.last();
                Some((nodes.len() - usize::from(closed)) as i64)
            }
            PrimitiveType::Relation => Some(
                primitive
                    .members
                    .unwrap_or(&[])
                    .iter()
                    .filter(|(kind, _, _)| kind == "node")
                    .count() as i64,
            ),
            PrimitiveType::Node => None,
        },
        RangeKind::Ways => match primitive.kind {
            PrimitiveType::Node => Some(
                referrers(data_set, primitive)
                    .iter()
                    .filter(|referrer| referrer.kind == PrimitiveType::Way)
                    .count() as i64,
            ),
            PrimitiveType::Relation => Some(
                primitive
                    .members
                    .unwrap_or(&[])
                    .iter()
                    .filter(|(kind, _, _)| kind == "way")
                    .count() as i64,
            ),
            PrimitiveType::Way => None,
        },
        RangeKind::Members => match primitive.kind {
            PrimitiveType::Relation => Some(primitive.members.unwrap_or(&[]).len() as i64),
            _ => None,
        },
        RangeKind::Tags => Some(primitive.tags.len() as i64),
        RangeKind::WayLength => match primitive.kind {
            PrimitiveType::Way => {
                let nodes = primitive.nodes.unwrap_or(&[]);
                let mut length = 0.0;
                let mut last: Option<(f64, f64)> = None;
                for id in nodes {
                    let current = data_set.node(*id).map(|node| (node.lat, node.lon));
                    if let (Some(last), Some(current)) = (last, current) {
                        length += great_circle_distance(last, current);
                    }
                    last = current;
                }
                Some(length as i64)
            }
            _ => None,
        },
        RangeKind::AreaSize => match primitive.kind {
            PrimitiveType::Way => {
                let nodes = primitive.nodes.unwrap_or(&[]);
                if !(nodes.len() > 1 && nodes.first() == nodes.last()) {
                    return None;
                }
                let projection = epsg54008()?;
                let coordinates: Vec<Option<(f64, f64)>> = nodes
                    .iter()
                    .map(|id| {
                        data_set
                            .node(*id)
                            .map(|node| projection.latlon2east_north(node.lat, node.lon))
                    })
                    .collect();
                // Geometry.getAreaAndPerimeter in EPSG:54008.
                let mut area = 0.0;
                let num_segments = nodes.len() - 1;
                let mut p1 = coordinates[0];
                for i in 1..=num_segments {
                    let p2 = coordinates[if i == num_segments { 0 } else { i }];
                    if let (Some(p1), Some(p2)) = (p1, p2) {
                        area += p1.0 * p2.1 - p2.0 * p1.1;
                    }
                    p1 = p2;
                }
                Some((area.abs() / 2.0) as i64)
            }
            // Multipolygon relations use the Multipolygon area port.
            PrimitiveType::Relation => {
                let relation = data_set.relation(primitive.id)?;
                let is_multipolygon = relation
                    .tags
                    .get("type")
                    .is_some_and(|t| t == "multipolygon" || t == "boundary");
                if !is_multipolygon {
                    return None;
                }
                let projection = epsg54008()?;
                crate::multipolygon::relation_area(data_set, relation, projection)
                    .map(|area| area as i64)
            }
            _ => None,
        },
    }
}

/// `EPSG:54008` (World Sinusoidal), the projection JOSM measures areas in.
pub(crate) fn epsg54008() -> Option<&'static crate::proj::Projection> {
    static PROJECTION: std::sync::OnceLock<Option<crate::proj::Projection>> =
        std::sync::OnceLock::new();
    PROJECTION
        .get_or_init(|| {
            crate::proj::build_projection(
                "+proj=sinu +lon_0=0 +x_0=0 +y_0=0 +datum=WGS84 +units=m +no_defs",
            )
            .ok()
        })
        .as_ref()
}

/// `ILatLon.greatCircleDistance` (haversine on the WGS84 semi-major axis).
fn great_circle_distance(a: (f64, f64), b: (f64, f64)) -> f64 {
    const EARTH_RADIUS: f64 = 6_378_137.0;
    let (lat1, lon1) = (a.0.to_radians(), a.1.to_radians());
    let (lat2, lon2) = (b.0.to_radians(), b.1.to_radians());
    let sin_half_lat = ((lat2 - lat1) / 2.0).sin();
    let sin_half_lon = ((lon2 - lon1) / 2.0).sin();
    let d = 2.0
        * EARTH_RADIUS
        * (sin_half_lat * sin_half_lat + lat1.cos() * lat2.cos() * sin_half_lon * sin_half_lon)
            .sqrt()
            .asin();
    if d.is_nan() {
        std::f64::consts::PI * EARTH_RADIUS
    } else {
        d
    }
}

/// One end of a `timestamp:` range: an empty minimum is 1980, an empty maximum is now.
fn parse_timestamp_bound(text: &str, min: bool) -> Result<i64, SearchParseError> {
    let text = text.trim();
    if text.is_empty() {
        if min {
            return parse_instant_millis("1980")
                .ok_or_else(|| SearchParseError::new("Cannot parse timestamp '1980'"));
        }
        return Ok(std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0));
    }
    parse_instant_millis(text)
        .ok_or_else(|| SearchParseError::new(format!("Cannot parse timestamp '{text}'")))
}

/// JOSM `DateUtils.parseInstant` for its fixed layouts, in milliseconds since the epoch.
/// The locale-dependent `SimpleDateFormat` fallback and the `ZonedDateTime.parse` slow path
/// are not ported; anything else is `None` (the original throws).
fn parse_instant_millis(s: &str) -> Option<i64> {
    fn check_layout(text: &str, pattern: &str) -> bool {
        if text.len() != pattern.len() {
            return false;
        }
        pattern.bytes().zip(text.bytes()).all(|(p, t)| {
            if p == b'x' {
                t.is_ascii_digit()
            } else {
                p == t
            }
        })
    }
    fn num(c: u8) -> i64 {
        i64::from(c - b'0')
    }
    fn part2(s: &str, off: usize) -> i64 {
        let b = s.as_bytes();
        10 * num(b[off]) + num(b[off + 1])
    }
    fn part3(s: &str, off: usize) -> i64 {
        let b = s.as_bytes();
        100 * num(b[off]) + 10 * num(b[off + 1]) + num(b[off + 2])
    }
    fn part4(s: &str, off: usize) -> i64 {
        let b = s.as_bytes();
        1000 * num(b[off]) + 100 * num(b[off + 1]) + 10 * num(b[off + 2]) + num(b[off + 3])
    }
    fn part6(s: &str, off: usize) -> i64 {
        let b = s.as_bytes();
        100_000 * num(b[off])
            + 10_000 * num(b[off + 1])
            + 1_000 * num(b[off + 2])
            + 100 * num(b[off + 3])
            + 10 * num(b[off + 4])
            + num(b[off + 5])
    }
    /// Days since 1970-01-01 for a proleptic Gregorian date, validating month and day
    /// like `ZonedDateTime.of` does.
    fn days_from_civil(year: i64, month: i64, day: i64) -> Option<i64> {
        if !(1..=12).contains(&month) {
            return None;
        }
        let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
        let days_in_month = [
            31,
            if leap { 29 } else { 28 },
            31,
            30,
            31,
            30,
            31,
            31,
            30,
            31,
            30,
            31,
        ][(month - 1) as usize];
        if !(1..=days_in_month).contains(&day) {
            return None;
        }
        let y = if month <= 2 { year - 1 } else { year };
        let era = if y >= 0 { y } else { y - 399 } / 400;
        let yoe = y - era * 400;
        let mp = (month + 9) % 12;
        let doy = (153 * mp + 2) / 5 + day - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        Some(era * 146_097 + doe - 719_468)
    }
    #[allow(clippy::too_many_arguments)]
    fn instant(
        year: i64,
        month: i64,
        day: i64,
        hour: i64,
        minute: i64,
        second: i64,
        millis: i64,
        plus_hours: i64,
    ) -> Option<i64> {
        if !(0..=23).contains(&hour) || !(0..=59).contains(&minute) || !(0..=59).contains(&second) {
            return None;
        }
        let days = days_from_civil(year, month, day)?;
        Some(
            days * 86_400_000
                + hour * 3_600_000
                + minute * 60_000
                + second * 1000
                + millis
                + plus_hours * 3_600_000,
        )
    }

    if check_layout(s, "xxxx-xx-xx") || check_layout(s, "xxxx-xx") || check_layout(s, "xxxx") {
        instant(
            part4(s, 0),
            if s.len() > 5 { part2(s, 5) } else { 1 },
            if s.len() > 8 { part2(s, 8) } else { 1 },
            0,
            0,
            0,
            0,
            0,
        )
    } else if check_layout(s, "xxxx-xx-xxTxx:xx:xxZ")
        || check_layout(s, "xxxx-xx-xxTxx:xx:xx")
        || check_layout(s, "xxxx:xx:xx xx:xx:xx")
        || check_layout(s, "xxxx/xx/xx xx:xx:xx")
        || check_layout(s, "xxxx-xx-xx xx:xx:xxZ")
        || check_layout(s, "xxxx-xx-xx xx:xx:xx UTC")
        || check_layout(s, "xxxx-xx-xxTxx:xx:xx+xx")
        || check_layout(s, "xxxx-xx-xxTxx:xx:xx-xx")
        || check_layout(s, "xxxx-xx-xxTxx:xx:xx+xx:00")
        || check_layout(s, "xxxx-xx-xxTxx:xx:xx-xx:00")
    {
        let plus_hours = if s.len() == 22 || s.len() == 25 {
            let plus_hr = part2(s, 20);
            if s.as_bytes()[19] == b'+' {
                -plus_hr
            } else {
                plus_hr
            }
        } else {
            0
        };
        instant(
            part4(s, 0),
            part2(s, 5),
            part2(s, 8),
            part2(s, 11),
            part2(s, 14),
            part2(s, 17),
            0,
            plus_hours,
        )
    } else if check_layout(s, "xxxx-xx-xxTxx:xx:xx.xxxZ")
        || check_layout(s, "xxxx-xx-xxTxx:xx:xx.xxx")
        || check_layout(s, "xxxx:xx:xx xx:xx:xx.xxx")
        || check_layout(s, "xxxx/xx/xx xx:xx:xx.xxx")
        || check_layout(s, "xxxx-xx-xxTxx:xx:xx.xxx+xx:00")
        || check_layout(s, "xxxx-xx-xxTxx:xx:xx.xxx-xx:00")
    {
        let plus_hours = if s.len() == 29 {
            let plus_hr = part2(s, 24);
            if s.as_bytes()[23] == b'+' {
                -plus_hr
            } else {
                plus_hr
            }
        } else {
            0
        };
        instant(
            part4(s, 0),
            part2(s, 5),
            part2(s, 8),
            part2(s, 11),
            part2(s, 14),
            part2(s, 17),
            part3(s, 20),
            plus_hours,
        )
    } else if check_layout(s, "xxxx/xx/xx xx:xx:xx.xxxxxx") {
        instant(
            part4(s, 0),
            part2(s, 5),
            part2(s, 8),
            part2(s, 11),
            part2(s, 14),
            part2(s, 17),
            part6(s, 20) / 1000,
            0,
        )
    } else {
        None
    }
}

fn in_data_source_area(primitive: &PrimitiveRef<'_>, data_set: &DataSet, all: bool) -> bool {
    if primitive.meta.deleted || primitive.meta.incomplete {
        return false;
    }
    let node_in_area = |node: &PrimitiveRef<'_>| match data_set.bounds {
        Some(bounds) => match (node.lat, node.lon) {
            (Some(lat), Some(lon)) => bounds.contains(lon, lat),
            _ => false,
        },
        None => false,
    };
    match primitive.kind {
        PrimitiveType::Node => node_in_area(primitive),
        PrimitiveType::Way => {
            let nodes = primitive.nodes.unwrap_or(&[]);
            if all {
                nodes.iter().all(|id| {
                    data_set
                        .node(*id)
                        .is_some_and(|node| node_in_area(&PrimitiveRef::node(node)))
                })
            } else {
                nodes.iter().any(|id| {
                    data_set
                        .node(*id)
                        .is_some_and(|node| node_in_area(&PrimitiveRef::node(node)))
                })
            }
        }
        PrimitiveType::Relation => {
            let members = primitive.members.unwrap_or(&[]);
            let mut any = false;
            for (kind, id, _) in members {
                let matched = PrimitiveType::from_name(kind)
                    .and_then(|kind| resolve(data_set, kind, *id))
                    .is_some_and(|member| in_data_source_area(&member, data_set, all));
                if all {
                    if !matched {
                        return false;
                    }
                } else if matched {
                    any = true;
                }
            }
            all || any
        }
    }
}

impl fmt::Display for Match {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Match::Always => f.write_str("Always"),
            Match::Not(inner) => write!(f, "!{inner}"),
            Match::And(lhs, rhs) => write!(
                f,
                "{} && {}",
                parenthesize(lhs, |m| matches!(m, Match::And(..))),
                parenthesize(rhs, |m| matches!(m, Match::And(..)))
            ),
            Match::Or(lhs, rhs) => write!(
                f,
                "{} || {}",
                parenthesize(lhs, |m| matches!(m, Match::Or(..))),
                parenthesize(rhs, |m| matches!(m, Match::Or(..)))
            ),
            Match::Xor(lhs, rhs) => write!(
                f,
                "{} ^ {}",
                parenthesize(lhs, |m| matches!(m, Match::Xor(..))),
                parenthesize(rhs, |m| matches!(m, Match::Xor(..)))
            ),
            Match::Any(any) => f.write_str(&any.search),
            Match::KeyValue(key_value) => write!(f, "{}={}", key_value.key, key_value.value),
            Match::ExactKeyValue(exact) => write!(f, "{}={}", exact.key, exact.value),
            Match::ValueComparison(comparison) => {
                let sign = match comparison.compare_mode {
                    -1 => "<",
                    1 => ">",
                    _ => "",
                };
                write!(
                    f,
                    "{}{}{}",
                    comparison.key,
                    sign,
                    comparison.reference_value.as_deref().unwrap_or("null")
                )
            }
            Match::Boolean { key, .. } => write!(f, "{key}?"),
            Match::Type(t) => write!(f, "type={}", t.name()),
            Match::User(user) => write!(f, "user={}", user.as_deref().unwrap_or("")),
            Match::Role(role) => write!(f, "role={role}"),
            Match::HasRole(role) => write!(f, "hasRole={}", role.as_deref().unwrap_or("")),
            Match::Nth { nth, modulo } => write!(f, "Nth{{nth={nth}, modulo={modulo}}}"),
            Match::Range(range) => write!(f, "{}={}-{}", range.kind.name(), range.min, range.max),
            Match::TimestampRange { min, max } => write!(f, "timestamp={min}-{max}"),
            Match::Parent(inner) => write!(f, "parent({inner})"),
            Match::Child(inner) => write!(f, "child({inner})"),
            Match::Modified => f.write_str("modified"),
            Match::Deleted => f.write_str("deleted"),
            Match::Selected => f.write_str("selected"),
            Match::Incomplete => f.write_str("incomplete"),
            Match::Untagged => f.write_str("untagged"),
            Match::Closed => f.write_str("closed"),
            Match::New => f.write_str("new"),
            Match::InDataSourceArea { all } => f.write_str(if *all {
                "allindownloadedarea"
            } else {
                "indownloadedarea"
            }),
        }
    }
}

fn parenthesize(m: &Match, same: impl Fn(&Match) -> bool) -> String {
    let is_binary = matches!(m, Match::And(..) | Match::Or(..) | Match::Xor(..));
    if is_binary && !same(m) {
        format!("({m})")
    } else {
        m.to_string()
    }
}

// ---------------------------------------------------------------------------------------
// Parser
// ---------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Op {
    And,
    Or,
    Xor,
}

#[derive(Clone, Debug)]
enum Item {
    Match(Box<Match>),
    Op(Op),
}

struct Parser {
    case_sensitive: bool,
    regex_search: bool,
    tokenizer: PushbackTokenizer,
}

/// `SearchCompiler.compile(String)`: default flags.
pub fn compile(search: &str) -> Result<Match, SearchParseError> {
    compile_with(search, false, false)
}

/// `SearchCompiler.compile(SearchSetting)` for the text part (MapCSS search not ported).
pub fn compile_with(
    search: &str,
    case_sensitive: bool,
    regex_search: bool,
) -> Result<Match, SearchParseError> {
    Parser {
        case_sensitive,
        regex_search,
        tokenizer: PushbackTokenizer::new(search),
    }
    .parse()
}

impl Parser {
    fn parse(&mut self) -> Result<Match, SearchParseError> {
        let m = self.parse_expression()?.unwrap_or(Match::Always);
        if !self.tokenizer.read_if_equal(Token::Eof) {
            return Err(SearchParseError::new(format!(
                "Unexpected token: {}",
                self.tokenizer.next_token()
            )));
        }
        Ok(m)
    }

    fn parse_expression(&mut self) -> Result<Option<Match>, SearchParseError> {
        let list = self.parse_expression_step1()?;
        Ok(Self::parse_expression_step2(list))
    }

    fn parse_expression_step1(&mut self) -> Result<Vec<Item>, SearchParseError> {
        let mut list = Vec::new();
        let mut token: Option<Op> = None;
        let mut error_message: Option<&'static str> = None;
        loop {
            match self.parse_factor()? {
                Some(factor) => {
                    if let Some(token) = token {
                        list.push(Item::Op(token));
                    }
                    list.push(Item::Match(Box::new(factor)));
                    if self.tokenizer.read_if_equal(Token::Or) {
                        token = Some(Op::Or);
                        error_message = Some("Missing parameter for OR");
                    } else if self.tokenizer.read_if_equal(Token::Xor) {
                        token = Some(Op::Xor);
                        error_message = Some("Missing parameter for XOR");
                    } else {
                        token = Some(Op::And);
                        error_message = None;
                    }
                }
                None => {
                    if let Some(message) = error_message {
                        return Err(SearchParseError::new(message));
                    }
                    break;
                }
            }
        }
        Ok(list)
    }

    fn parse_expression_step2(list: Vec<Item>) -> Option<Match> {
        let mut result: Option<Match> = None;
        let mut index = list.len() as isize - 1;
        while index >= 0 {
            match &list[index as usize] {
                Item::Match(m) if result.is_none() => result = Some((**m).clone()),
                Item::Op(op) if index > 0 => {
                    let Item::Match(factor) = &list[(index - 1) as usize] else {
                        index -= 1;
                        continue;
                    };
                    let right = result.clone().unwrap_or(Match::Always);
                    let left = (**factor).clone();
                    result = Some(match op {
                        Op::Or => Match::Or(Box::new(left), Box::new(right)),
                        Op::Xor => Match::Xor(Box::new(left), Box::new(right)),
                        Op::And => Match::binary(left, right),
                    });
                    index -= 1;
                }
                _ => {}
            }
            index -= 1;
        }
        result
    }

    fn parse_factor(&mut self) -> Result<Option<Match>, SearchParseError> {
        if self.tokenizer.read_if_equal(Token::LeftParent) {
            let expression = self.parse_expression()?;
            if !self.tokenizer.read_if_equal(Token::RightParent) {
                return Err(SearchParseError::new(format!(
                    "{} expected, got {}",
                    Token::RightParent,
                    self.tokenizer.next_token()
                )));
            }
            return Ok(Some(expression.unwrap_or(Match::Always)));
        } else if self.tokenizer.read_if_equal(Token::Not) {
            let inner = self
                .parse_factor()?
                .ok_or_else(|| SearchParseError::new("Missing operator for NOT"))?;
            return Ok(Some(Match::Not(Box::new(inner))));
        } else if self.tokenizer.read_if_equal(Token::Key) {
            let key = self.tokenizer.get_text().unwrap_or_default().to_string();
            if self.tokenizer.read_if_equal(Token::Equals) {
                let value = self.tokenizer.read_text_or_number();
                return Ok(Some(
                    Match::ExactKeyValue(ExactKeyValue::new(
                        self.regex_search,
                        self.case_sensitive,
                        key,
                        value,
                    )?)
                    .validate()?,
                ));
            } else if self.tokenizer.read_if_equal(Token::Tilde) {
                let value = self.tokenizer.read_text_or_number();
                return Ok(Some(
                    Match::ExactKeyValue(ExactKeyValue::new(
                        true,
                        self.case_sensitive,
                        key,
                        value,
                    )?)
                    .validate()?,
                ));
            } else if self.tokenizer.read_if_equal(Token::LessThan) {
                let value = self.tokenizer.read_text_or_number();
                return Ok(Some(
                    Match::ValueComparison(ValueComparisonMatch::new(key, value, -1)).validate()?,
                ));
            } else if self.tokenizer.read_if_equal(Token::GreaterThan) {
                let value = self.tokenizer.read_text_or_number();
                return Ok(Some(
                    Match::ValueComparison(ValueComparisonMatch::new(key, value, 1)).validate()?,
                ));
            } else if self.tokenizer.read_if_equal(Token::Colon) {
                if let Some(m) = self.parse_keyword(&key, true)? {
                    return Ok(Some(m));
                }
                let value = self.tokenizer.read_text_or_number();
                return match value {
                    None => Ok(Some(
                        Match::ExactKeyValue(ExactKeyValue::new(
                            self.regex_search,
                            self.case_sensitive,
                            key,
                            Some("*".to_string()),
                        )?)
                        .validate()?,
                    )),
                    Some(value) => Ok(Some(
                        Match::KeyValue(KeyValueMatch::new(
                            key,
                            value,
                            self.regex_search,
                            self.case_sensitive,
                        )?)
                        .validate()?,
                    )),
                };
            } else if self.tokenizer.read_if_equal(Token::QuestionMark) {
                return Ok(Some(Match::Boolean {
                    key,
                    default_value: false,
                }));
            } else if let Some(m) = self.parse_keyword(&key, false)? {
                return Ok(Some(m));
            } else {
                return Ok(Some(
                    Match::Any(AnyMatch::new(&key, self.regex_search, self.case_sensitive)?)
                        .validate()?,
                ));
            }
        }
        Ok(None)
    }

    /// The keyword factories. `with_tokenizer` is false for a bare keyword (like `modified`),
    /// true after `key:` (like `type:node`).
    fn parse_keyword(
        &mut self,
        key: &str,
        with_tokenizer: bool,
    ) -> Result<Option<Match>, SearchParseError> {
        let simple = match key {
            "modified" => Some(Match::Modified),
            "deleted" => Some(Match::Deleted),
            "selected" => Some(Match::Selected),
            "incomplete" => Some(Match::Incomplete),
            "untagged" => Some(Match::Untagged),
            "closed" => Some(Match::Closed),
            "new" => Some(Match::New),
            "indownloadedarea" => Some(Match::InDataSourceArea { all: false }),
            "allindownloadedarea" => Some(Match::InDataSourceArea { all: true }),
            _ => None,
        };
        if let Some(simple) = simple {
            return Ok(Some(simple));
        }
        if key == "parent" || key == "child" {
            let operand = self.parse_factor()?.unwrap_or(Match::Always);
            return Ok(Some(if key == "parent" {
                Match::Parent(Box::new(operand))
            } else {
                Match::Child(Box::new(operand))
            }));
        }
        if !with_tokenizer {
            return match key {
                "id" | "version" | "changeset" | "nodes" | "ways" | "members" | "tags" | "type"
                | "user" | "role" | "nth" | "nth%" | "hasRole" | "preset" | "timestamp"
                | "areasize" | "waylength" => Err(SearchParseError::new(format!(
                    "Expecting <code>:</code> after <i>{key}</i>"
                ))),
                _ => Ok(None),
            };
        }
        let m = match key {
            "id" => Match::Range(RangeMatch::new(
                RangeKind::Id,
                self.tokenizer
                    .read_range("Range of primitive ids expected")?,
            )),
            "version" => Match::Range(RangeMatch::new(
                RangeKind::Version,
                self.tokenizer.read_range("Range of versions expected")?,
            )),
            "changeset" => Match::Range(RangeMatch::new(
                RangeKind::Changeset,
                self.tokenizer
                    .read_range("Range of changeset ids expected")?,
            )),
            "nodes" => Match::Range(RangeMatch::new(
                RangeKind::Nodes,
                self.tokenizer.read_range("Range of numbers expected")?,
            )),
            "ways" => Match::Range(RangeMatch::new(
                RangeKind::Ways,
                self.tokenizer.read_range("Range of numbers expected")?,
            )),
            "members" => Match::Range(RangeMatch::new(
                RangeKind::Members,
                self.tokenizer.read_range("Range of numbers expected")?,
            )),
            "tags" => Match::Range(RangeMatch::new(
                RangeKind::Tags,
                self.tokenizer.read_range("Range of numbers expected")?,
            )),
            "type" => {
                let value = self.tokenizer.read_text_or_number().unwrap_or_default();
                match PrimitiveType::from_name(&value) {
                    Some(t) => Match::Type(t),
                    None => {
                        return Err(SearchParseError::new(format!(
                            "Unknown primitive type: {value}. Allowed values are node, way or relation"
                        )));
                    }
                }
            }
            "user" => Match::User(match self.tokenizer.read_text_or_number() {
                Some(user) if user == "anonymous" => None,
                other => other,
            }),
            "role" => Match::Role(self.tokenizer.read_text_or_number().unwrap_or_default()),
            "hasRole" => Match::HasRole(self.tokenizer.read_text_or_number()),
            "nth" => Match::Nth {
                nth: self.tokenizer.read_number("Positive integer expected")? as i32,
                modulo: false,
            },
            "nth%" => {
                let nth = self.tokenizer.read_number("Positive integer expected")? as i32;
                if nth == 0 {
                    return Err(SearchParseError::new("Non-zero integer expected"));
                }
                Match::Nth { nth, modulo: true }
            }
            // Needs JOSM's preset index, which this headless module does not have.
            "preset" => {
                return Err(SearchParseError::new(format!(
                    "Search keyword not ported: {key}"
                )));
            }
            "areasize" => Match::Range(RangeMatch::new(
                RangeKind::AreaSize,
                self.tokenizer.read_range("Range of numbers expected")?,
            )),
            "waylength" => Match::Range(RangeMatch::new(
                RangeKind::WayLength,
                self.tokenizer.read_range("Range of numbers expected")?,
            )),
            "timestamp" => {
                let value = self.tokenizer.read_text_or_number().unwrap_or_default();
                // Leading/trailing space keeps the expected split (e.g. "a--" => {"a", ""}).
                let range_s = format!(" {value} ");
                let parts: Vec<&str> = range_s.split('/').collect();
                match parts.len() {
                    1 => Match::KeyValue(KeyValueMatch::new(
                        "timestamp".to_string(),
                        range_s.trim().to_string(),
                        self.regex_search,
                        self.case_sensitive,
                    )?)
                    .validate()?,
                    2 => Match::TimestampRange {
                        min: parse_timestamp_bound(parts[0], true)?,
                        max: parse_timestamp_bound(parts[1], false)?,
                    },
                    _ => {
                        return Err(SearchParseError::new("Expecting min/max after timestamp"));
                    }
                }
            }
            _ => return Ok(None),
        };
        Ok(Some(m))
    }
}

// ---------------------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::osm::Bounds;

    fn tags(pairs: &[(&str, &str)]) -> Tags {
        let mut tags = Tags::new();
        for (key, value) in pairs {
            tags.put(*key, *value);
        }
        tags
    }

    fn node(id: i64, lon: f64, lat: f64, pairs: &[(&str, &str)]) -> Node {
        Node {
            id,
            lon,
            lat,
            tags: tags(pairs),
        }
    }

    fn expr(expression: &str) -> Match {
        compile(expression).unwrap()
    }

    // ---- tokenizer ----

    #[test]
    fn tokenizer_splits_operators_and_text() {
        let mut t = PushbackTokenizer::new("foo=bar (baz) -qux | ^ ?");
        assert_eq!(t.next_token(), Token::Key);
        assert_eq!(t.get_text(), Some("foo"));
        assert_eq!(t.next_token(), Token::Equals);
        assert_eq!(t.next_token(), Token::Key);
        assert_eq!(t.get_text(), Some("bar"));
        assert_eq!(t.next_token(), Token::LeftParent);
        assert_eq!(t.next_token(), Token::Key);
        assert_eq!(t.next_token(), Token::RightParent);
        assert_eq!(t.next_token(), Token::Not);
        assert_eq!(t.next_token(), Token::Key);
        assert_eq!(t.get_text(), Some("qux"));
        assert_eq!(t.next_token(), Token::Or);
        assert_eq!(t.next_token(), Token::Xor);
        assert_eq!(t.next_token(), Token::QuestionMark);
        assert_eq!(t.next_token(), Token::Eof);
        assert_eq!(t.next_token(), Token::Eof);
    }

    #[test]
    fn tokenizer_quoted_text_and_escapes() {
        let mut t = PushbackTokenizer::new(r#""foo=\"bar" baz\ qux"#);
        assert_eq!(t.next_token(), Token::Key);
        assert_eq!(t.get_text(), Some("foo=\"bar"));
        assert_eq!(t.next_token(), Token::Key);
        assert_eq!(t.get_text(), Some("baz qux"));
    }

    #[test]
    fn tokenizer_numbers_and_ranges() {
        let mut t = PushbackTokenizer::new("1 2-5 -3 -7--2");
        assert_eq!(t.read_range("range").unwrap(), Range { start: 1, end: 1 });
        assert_eq!(t.read_range("range").unwrap(), Range { start: 2, end: 5 });
        assert_eq!(t.read_range("range").unwrap(), Range { start: 0, end: 3 });
        assert_eq!(t.read_range("range").unwrap(), Range { start: -7, end: -2 });
        assert!(t.read_range("range").is_err());
    }

    #[test]
    fn tokenizer_pushback() {
        let mut t = PushbackTokenizer::new("abc def");
        assert_eq!(t.read_text_or_number().as_deref(), Some("abc"));
        assert!(!t.read_if_equal(Token::Equals));
        assert!(!t.read_if_equal(Token::Equals));
        assert_eq!(t.read_text_or_number().as_deref(), Some("def"));
    }

    // ---- tag matches ----

    #[test]
    fn any_word_matches_keys_and_values() {
        let m = expr("foo");
        assert!(m.matches_tags(&tags(&[("foobar", "true")])));
        assert!(m.matches_tags(&tags(&[("name", "hello-foo-xy")])));
        assert!(!m.matches_tags(&tags(&[("name", "X")])));
        assert_eq!(m.to_string(), "foo");
    }

    #[test]
    fn equals_is_exact() {
        let m = expr("foo=bar");
        assert!(!m.matches_tags(&tags(&[("foobar", "true")])));
        assert!(m.matches_tags(&tags(&[("foo", "bar")])));
        assert!(!m.matches_tags(&tags(&[("fooX", "bar")])));
        assert!(!m.matches_tags(&tags(&[("foo", "barX")])));
        assert_eq!(m.to_string(), "foo=bar");
    }

    #[test]
    fn regexp_by_tilde() {
        let m = expr("foo~[Bb]a[rz]");
        assert!(!m.matches_tags(&tags(&[("foobar", "true")])));
        assert!(!m.matches_tags(&tags(&[("foo", "foo")])));
        assert!(m.matches_tags(&tags(&[("foo", "bar")])));
        assert!(m.matches_tags(&tags(&[("foo", "baz")])));
        assert!(m.matches_tags(&tags(&[("foo", "Baz")])));
        assert_eq!(m.to_string(), "foo=[Bb]a[rz]");
    }

    #[test]
    fn regexp_case_sensitive_setting() {
        let m = compile_with("foo=\"^bar$\"", false, true).unwrap();
        assert!(m.matches_tags(&tags(&[("foo", "bar")])));
        assert!(m.matches_tags(&tags(&[("foo", "BAR")])));
        let m = compile_with("foo=\"^bar$\"", true, true).unwrap();
        assert!(m.matches_tags(&tags(&[("foo", "bar")])));
        assert!(!m.matches_tags(&tags(&[("foo", "BAR")])));
    }

    #[test]
    fn comparisons() {
        let c1 = expr("start_date>1950");
        assert!(c1.matches_tags(&tags(&[("start_date", "1950-01-01")])));
        assert!(c1.matches_tags(&tags(&[("start_date", "1960")])));
        assert!(!c1.matches_tags(&tags(&[("start_date", "1950")])));
        assert!(!c1.matches_tags(&tags(&[("start_date", "1000")])));
        assert!(c1.matches_tags(&tags(&[("start_date", "101010")])));

        let c2 = expr("start_date<1960");
        assert!(c2.matches_tags(&tags(&[("start_date", "1950-01-01")])));
        assert!(!c2.matches_tags(&tags(&[("start_date", "1960")])));
        assert!(c2.matches_tags(&tags(&[("start_date", "1950")])));

        let c3 = expr("name<I");
        assert!(c3.matches_tags(&tags(&[("name", "Alpha")])));
        assert!(!c3.matches_tags(&tags(&[("name", "Sigma")])));

        let c5 = expr("height>180");
        assert!(c5.matches_tags(&tags(&[("height", "200")])));
        assert!(!c5.matches_tags(&tags(&[("height", "50")])));
        assert!(!c5.matches_tags(&tags(&[("height", "fixme")])));
    }

    #[test]
    fn empty_value_and_key_exists() {
        let m = expr("access=");
        assert!(m.matches_tags(&tags(&[("access", "")])));
        assert!(!m.matches_tags(&tags(&[("access", "private")])));

        let m = expr("surface:");
        assert!(m.matches_tags(&tags(&[("surface", "")])));
        assert!(m.matches_tags(&tags(&[("surface", "wood")])));
        assert!(!m.matches_tags(&tags(&[("surface:source", "xxx")])));
        assert!(!m.matches_tags(&tags(&[("foo", "bar")])));
    }

    #[test]
    fn boolean_logic_and_display() {
        assert_eq!(expr("foo AND bar AND baz").to_string(), "foo && bar && baz");
        assert_eq!(
            expr("foo AND (bar OR baz)").to_string(),
            "foo && (bar || baz)"
        );
        assert_eq!(expr("foo OR (bar baz)").to_string(), "foo || (bar && baz)");
        assert_eq!(
            expr("foo1 OR (bar1 bar2 baz1 XOR baz2) OR foo2").to_string(),
            "foo1 || (bar1 && bar2 && (baz1 ^ baz2)) || foo2"
        );
        assert_eq!(
            expr("foo1 XOR (baz1 XOR (bar baz))").to_string(),
            "foo1 ^ baz1 ^ (bar && baz)"
        );
        assert_eq!(
            expr("foo1 XOR ((baz1 baz2) XOR (bar OR baz))").to_string(),
            "foo1 ^ (baz1 && baz2) ^ (bar || baz)"
        );
    }

    #[test]
    fn boolean_match_question_mark() {
        let m = expr("building?");
        assert!(m.matches_tags(&tags(&[("building", "yes")])));
        assert!(m.matches_tags(&tags(&[("building", "true")])));
        assert!(m.matches_tags(&tags(&[("building", "1")])));
        assert!(m.matches_tags(&tags(&[("building", "on")])));
        assert!(!m.matches_tags(&tags(&[("building", "no")])));
        assert!(!m.matches_tags(&tags(&[("building", "church")])));
        assert!(!m.matches_tags(&tags(&[("other", "yes")])));
    }

    #[test]
    fn build_search_string_round_trip() {
        let search = "\"foo=\"=\"bar\\\"\"";
        let m = expr(search);
        assert!(m.matches_tags(&tags(&[("foo=", "bar\"")])));
        assert!(!m.matches_tags(&tags(&[("foo=", "=bar")])));
        let search = "\"foo=\"=*";
        let m = expr(search);
        assert!(m.matches_tags(&tags(&[("foo=", "bar\"")])));
        assert!(m.matches_tags(&tags(&[("foo=", "=bar")])));
    }

    #[test]
    fn parse_errors() {
        assert!(compile("foo type bar").is_err());
        assert_eq!(
            compile("foo type bar").unwrap_err().0,
            "Expecting <code>:</code> after <i>type</i>"
        );
        assert!(compile("maxweight<").is_err());
        assert!(compile("maxweight>").is_err());
        assert!(compile("nth%: 0").is_err());
        assert!(compile("(foo").is_err());
        assert!(compile("foo OR").is_err());
        assert!(compile("foo XOR").is_err());
        assert!(compile("-").is_err());
    }

    #[test]
    fn way_length_matches_josm() {
        let mut ds = DataSet::default();
        ds.nodes.push(node(1, 0.0, 0.0, &[]));
        ds.nodes.push(node(2, 0.001, 0.0, &[]));
        ds.nodes.push(node(3, 0.001, 0.001, &[]));
        ds.ways.push(Way {
            id: 10,
            nodes: vec![1, 2, 3],
            tags: Tags::new(),
        });
        // Recorded from JOSM: Way.getLength() = 222.63898158654715 m.
        assert!(matches_primitive(
            "waylength:222",
            PrimitiveRef::way(&ds.ways[0]),
            &ds
        ));
        assert!(matches_primitive(
            "waylength:200-300",
            PrimitiveRef::way(&ds.ways[0]),
            &ds
        ));
        assert!(!matches_primitive(
            "waylength:223",
            PrimitiveRef::way(&ds.ways[0]),
            &ds
        ));
        // Only ways have a length.
        assert!(!matches_primitive(
            "waylength:0-100000",
            PrimitiveRef::node(&ds.nodes[0]),
            &ds
        ));
    }

    #[test]
    fn area_size_matches_josm() {
        let mut ds = DataSet::default();
        ds.nodes.push(node(1, 0.0, 0.0, &[]));
        ds.nodes.push(node(2, 0.01, 0.0, &[]));
        ds.nodes.push(node(3, 0.01, 0.01, &[]));
        ds.nodes.push(node(4, 0.0, 0.01, &[]));
        ds.ways.push(Way {
            id: 10,
            nodes: vec![1, 2, 3, 4, 1],
            tags: Tags::new(),
        });
        ds.ways.push(Way {
            id: 11,
            nodes: vec![1, 2, 3],
            tags: Tags::new(),
        });
        // Recorded from JOSM: Geometry.computeArea(square) = 1230907.1987438495 m².
        assert!(matches_primitive(
            "areasize:1230907",
            PrimitiveRef::way(&ds.ways[0]),
            &ds
        ));
        assert!(!matches_primitive(
            "areasize:1230908",
            PrimitiveRef::way(&ds.ways[0]),
            &ds
        ));
        // Open ways have no area.
        assert!(!matches_primitive(
            "areasize:0-100000000",
            PrimitiveRef::way(&ds.ways[1]),
            &ds
        ));

        let mut ds60 = DataSet::default();
        ds60.nodes.push(node(1, 10.0, 60.0, &[]));
        ds60.nodes.push(node(2, 10.01, 60.0, &[]));
        ds60.nodes.push(node(3, 10.01, 60.01, &[]));
        ds60.nodes.push(node(4, 10.0, 60.01, &[]));
        ds60.ways.push(Way {
            id: 10,
            nodes: vec![1, 2, 3, 4, 1],
            tags: Tags::new(),
        });
        // Recorded from JOSM: 621587.2419433594 m² at latitude 60.
        assert!(matches_primitive(
            "areasize:621587",
            PrimitiveRef::way(&ds60.ways[0]),
            &ds60
        ));

        // Multipolygon relations, values recorded from JOSM (multipolygon-area.osm).
        let mp = crate::osm::open_file(std::path::Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../fixtures/multipolygon-area.osm"
        )))
        .unwrap();
        let relation = mp.relation(201).unwrap();
        assert!(matches_primitive(
            "areasize:542220",
            PrimitiveRef::relation(relation),
            &mp
        ));
        assert!(!matches_primitive(
            "areasize:542221",
            PrimitiveRef::relation(relation),
            &mp
        ));
        // An incomplete multipolygon has no area.
        assert!(!matches_primitive(
            "areasize:0-100000000",
            PrimitiveRef::relation(mp.relation(204).unwrap()),
            &mp
        ));
    }

    #[test]
    fn timestamp_parsing_and_ranges() {
        assert_eq!(
            parse_instant_millis("2020-01-01T00:00:00Z"),
            Some(1577836800000)
        );
        assert_eq!(parse_instant_millis("2020-01-01"), Some(1577836800000));
        assert_eq!(parse_instant_millis("2020-01"), Some(1577836800000));
        assert_eq!(parse_instant_millis("2020"), Some(1577836800000));
        assert_eq!(
            parse_instant_millis("2020-01-02T03:04:05Z"),
            Some(1577934245000)
        );
        assert_eq!(
            parse_instant_millis("2020-01-02T03:04:05+01:00"),
            Some(1577930645000)
        );
        assert_eq!(
            parse_instant_millis("2020-01-02T03:04:05.678Z"),
            Some(1577934245678)
        );
        assert_eq!(
            parse_instant_millis("2020/01/02 03:04:05.678901"),
            Some(1577934245678)
        );
        assert_eq!(parse_instant_millis("2020-13-01"), None);
        assert_eq!(parse_instant_millis("2020-02-30"), None);
        assert_eq!(parse_instant_millis("not a date"), None);

        let n = node(1, 0.0, 0.0, &[]);
        let mut primitive = PrimitiveRef::node(&n);
        primitive.meta.timestamp = Some("2020-06-15T12:00:00Z");
        let ds = DataSet::default();
        assert!(matches_primitive(
            "timestamp:2020-01-01/2020-12-31",
            primitive.clone(),
            &ds
        ));
        assert!(!matches_primitive(
            "timestamp:2021-01-01/2021-12-31",
            primitive.clone(),
            &ds
        ));
        assert!(matches_primitive(
            "timestamp:2020-06-15",
            primitive.clone(),
            &ds
        ));
        // A full instant contains colons, so it must be quoted like in JOSM.
        assert!(matches_primitive(
            "timestamp:\"2020-06-15T12:00:00Z\"",
            primitive.clone(),
            &ds
        ));
        assert_eq!(
            compile("timestamp:2020-01-01/2020-12-31")
                .unwrap()
                .to_string(),
            "timestamp=1577836800000-1609372800000"
        );
        assert!(compile("timestamp:1/2/3").is_err());
    }

    #[test]
    fn non_regression_21463() {
        let m = expr("foo () () () bar");
        assert!(m.matches_tags(&tags(&[("foo", "bar")])));
        assert!(!m.matches_tags(&tags(&[("name", "bar")])));
    }

    // ---- structural matches over a data set ----

    fn data_set() -> DataSet {
        let mut ds = DataSet::default();
        ds.nodes.push(node(1, 1.0, 1.0, &[]));
        ds.nodes.push(node(2, 2.0, 2.0, &[]));
        ds.nodes.push(node(3, 3.0, 3.0, &[]));
        ds.ways.push(Way {
            id: 10,
            nodes: vec![1, 2, 3],
            tags: tags(&[("highway", "residential")]),
        });
        ds.ways.push(Way {
            id: 11,
            nodes: vec![1, 2],
            tags: Tags::new(),
        });
        ds.relations.push(Relation {
            id: 20,
            members: vec![
                ("way".into(), 10, "outer".into()),
                ("way".into(), 11, "inner".into()),
            ],
            tags: Tags::new(),
        });
        ds
    }

    fn matches_primitive(expression: &str, primitive: PrimitiveRef<'_>, ds: &DataSet) -> bool {
        expr(expression).matches(&primitive, ds)
    }

    #[test]
    fn type_matches() {
        let ds = data_set();
        assert!(matches_primitive(
            "type:node",
            PrimitiveRef::node(&ds.nodes[0]),
            &ds
        ));
        assert!(!matches_primitive(
            "type:node",
            PrimitiveRef::way(&ds.ways[0]),
            &ds
        ));
        assert!(matches_primitive(
            "type:way",
            PrimitiveRef::way(&ds.ways[0]),
            &ds
        ));
        assert!(matches_primitive(
            "type:relation",
            PrimitiveRef::relation(&ds.relations[0]),
            &ds
        ));
        assert!(compile("type:foo").is_err());
    }

    #[test]
    fn closed_and_untagged() {
        let mut ds = data_set();
        ds.ways.push(Way {
            id: 12,
            nodes: vec![1, 2, 1],
            tags: Tags::new(),
        });
        assert!(matches_primitive(
            "closed",
            PrimitiveRef::way(&ds.ways[2]),
            &ds
        ));
        assert!(!matches_primitive(
            "closed",
            PrimitiveRef::way(&ds.ways[0]),
            &ds
        ));
        assert!(!matches_primitive(
            "untagged",
            PrimitiveRef::way(&ds.ways[0]),
            &ds
        ));
        assert!(matches_primitive(
            "untagged",
            PrimitiveRef::way(&ds.ways[1]),
            &ds
        ));
        assert!(matches_primitive(
            "untagged",
            PrimitiveRef::node(&ds.nodes[0]),
            &ds
        ));
    }

    #[test]
    fn counts() {
        let ds = data_set();
        assert!(matches_primitive(
            "nodes:3",
            PrimitiveRef::way(&ds.ways[0]),
            &ds
        ));
        assert!(!matches_primitive(
            "nodes:2",
            PrimitiveRef::way(&ds.ways[0]),
            &ds
        ));
        assert!(matches_primitive(
            "nodes:0",
            PrimitiveRef::relation(&ds.relations[0]),
            &ds
        ));
        assert!(matches_primitive(
            "ways:2",
            PrimitiveRef::node(&ds.nodes[0]),
            &ds
        ));
        assert!(matches_primitive(
            "ways:2",
            PrimitiveRef::relation(&ds.relations[0]),
            &ds
        ));
        assert!(matches_primitive(
            "members:2",
            PrimitiveRef::relation(&ds.relations[0]),
            &ds
        ));
        assert!(matches_primitive(
            "tags:1",
            PrimitiveRef::way(&ds.ways[0]),
            &ds
        ));
    }

    #[test]
    fn role_and_has_role() {
        let ds = data_set();
        assert!(matches_primitive(
            "role:outer",
            PrimitiveRef::way(&ds.ways[0]),
            &ds
        ));
        assert!(!matches_primitive(
            "role:inner",
            PrimitiveRef::way(&ds.ways[0]),
            &ds
        ));
        assert!(matches_primitive(
            "hasRole:inner",
            PrimitiveRef::relation(&ds.relations[0]),
            &ds
        ));
        assert!(!matches_primitive(
            "hasRole:outer",
            PrimitiveRef::way(&ds.ways[0]),
            &ds
        ));
    }

    #[test]
    fn parent_child_and_nth() {
        let ds = data_set();
        assert!(matches_primitive(
            "parent(type:node)",
            PrimitiveRef::way(&ds.ways[0]),
            &ds
        ));
        assert!(!matches_primitive(
            "parent(highway)",
            PrimitiveRef::way(&ds.ways[0]),
            &ds
        ));
        assert!(matches_primitive(
            "parent(highway)",
            PrimitiveRef::relation(&ds.relations[0]),
            &ds
        ));
        assert!(matches_primitive(
            "child(type:relation)",
            PrimitiveRef::way(&ds.ways[0]),
            &ds
        ));
        assert!(matches_primitive(
            "nth:0",
            PrimitiveRef::node(&ds.nodes[0]),
            &ds
        ));
        assert!(matches_primitive(
            "nth:1",
            PrimitiveRef::node(&ds.nodes[1]),
            &ds
        ));
        assert!(!matches_primitive(
            "nth:2",
            PrimitiveRef::node(&ds.nodes[1]),
            &ds
        ));
        assert!(matches_primitive(
            "nth:-1",
            PrimitiveRef::node(&ds.nodes[2]),
            &ds
        ));
    }

    #[test]
    fn id_range_and_new() {
        let ds = data_set();
        assert!(matches_primitive(
            "id:1-2",
            PrimitiveRef::node(&ds.nodes[0]),
            &ds
        ));
        assert!(!matches_primitive(
            "id:2-3",
            PrimitiveRef::node(&ds.nodes[0]),
            &ds
        ));
        let local = node(-4, 0.0, 0.0, &[]);
        assert!(matches_primitive("id:0", PrimitiveRef::node(&local), &ds));
        assert!(matches_primitive("new", PrimitiveRef::node(&local), &ds));
        assert!(!matches_primitive(
            "new",
            PrimitiveRef::node(&ds.nodes[0]),
            &ds
        ));
    }

    #[test]
    fn in_downloaded_area() {
        let mut ds = data_set();
        ds.bounds = Some(Bounds {
            min_lat: 0.0,
            min_lon: 0.0,
            max_lat: 2.5,
            max_lon: 2.5,
        });
        assert!(matches_primitive(
            "indownloadedarea",
            PrimitiveRef::node(&ds.nodes[0]),
            &ds
        ));
        assert!(!matches_primitive(
            "indownloadedarea",
            PrimitiveRef::node(&ds.nodes[2]),
            &ds
        ));
        assert!(matches_primitive(
            "indownloadedarea",
            PrimitiveRef::way(&ds.ways[1]),
            &ds
        ));
        assert!(!matches_primitive(
            "allindownloadedarea",
            PrimitiveRef::way(&ds.ways[0]),
            &ds
        ));
        assert!(matches_primitive(
            "allindownloadedarea",
            PrimitiveRef::way(&ds.ways[1]),
            &ds
        ));
        assert!(matches_primitive(
            "indownloadedarea",
            PrimitiveRef::relation(&ds.relations[0]),
            &ds
        ));
        assert!(!matches_primitive(
            "allindownloadedarea",
            PrimitiveRef::relation(&ds.relations[0]),
            &ds
        ));
        let mut none = data_set();
        none.bounds = None;
        assert!(!matches_primitive(
            "indownloadedarea",
            PrimitiveRef::node(&none.nodes[0]),
            &none
        ));
    }

    #[test]
    fn user_and_metadata_matches() {
        let ds = data_set();
        let mut primitive = PrimitiveRef::node(&ds.nodes[0]);
        primitive.meta.user = Some("foobar");
        assert!(expr("user:foobar").matches(&primitive, &ds));
        assert!(!expr("user:anonymous").matches(&primitive, &ds));
        let anonymous = PrimitiveRef::node(&ds.nodes[1]);
        assert!(expr("user:anonymous").matches(&anonymous, &ds));
        assert!(!expr("user:foobar").matches(&anonymous, &ds));
    }

    // ---- SearchSetting ----

    #[test]
    fn search_setting_round_trip() {
        let setting = SearchSetting::read_from_string("RCR type:node").unwrap();
        assert_eq!(setting.mode, SearchMode::Replace);
        assert!(setting.case_sensitive);
        assert!(setting.regex_search);
        assert_eq!(setting.text, "type:node");
        assert_eq!(setting.write_to_string(), "RCR type:node");

        let plain = SearchSetting::read_from_string("type:node").unwrap();
        assert_eq!(plain.mode, SearchMode::Replace);
        assert_eq!(plain.text, "type:node");

        let add = SearchSetting::read_from_string("ACMRA foo").unwrap();
        assert_eq!(add.mode, SearchMode::Add);
        assert!(add.case_sensitive && add.regex_search && add.map_css_search && add.all_elements);
        assert_eq!(add.text, "foo");

        assert!(SearchSetting::read_from_string("").is_none());
        assert!(SearchSetting::from_string("").is_none());
        assert_eq!(SearchSetting::from_string("foo").unwrap().text, "foo");
        assert_eq!(SearchMode::from_code('D'), Some(SearchMode::Remove));
        assert_eq!(SearchMode::from_code('X'), None);
    }
}
