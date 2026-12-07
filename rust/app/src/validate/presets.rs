//! A minimal tagging-presets engine: enough of JOSM's `TaggingPreset` model for
//! `TagChecker` to look up keys and values, match presets and read their types/regions.
//!
//! The preset XML (`resources/data/defaultpresets.xml`) is parsed with a small,
//! dependency-free XML reader. `<chunk>`/`<reference>` are expanded, keyed items
//! (`<text>`, `<combo>`, `<multiselect>`, `<check>`, `<key>`) are collected recursively
//! from every `<preset>`, and their values come from `values="..."`, `<list_entry>`
//! children or the item's own defaults.
//!
//! The headless CLI does not load tagging presets (JOSM loads them in the GUI), so
//! `TagChecker` runs without an index there; this module is the engine a GUI or an
//! explicit preset source will use.

// The headless CLI does not load tagging presets, so most of this engine is only used by
// tests (and future GUI wiring) in this build.
#![allow(dead_code)]

use std::collections::{HashMap, HashSet};

#[derive(Clone, Debug, Default)]
#[allow(dead_code)] // Read by the tag checker in the GUI and by tests; the CLI loads no presets.
pub struct Preset {
    pub name: String,
    pub types: Vec<String>,
    pub regions: Vec<String>,
    pub exclude_regions: bool,
    pub items: Vec<PresetItem>,
}

#[derive(Clone, Debug, Default)]
#[allow(dead_code)]
pub struct PresetItem {
    /// `text`, `combo`, `multiselect`, `check`, `key` or `roles`.
    pub item_type: String,
    pub key: String,
    pub values: Vec<String>,
    /// `match` attribute: `none`, `key`, `key!`, `keyvalue`, `keyvalue!`.
    pub match_type: Option<String>,
    /// The `<role>` children of a `<roles>` item.
    pub roles: Vec<Role>,
}

/// A relation member role of a `<roles>` preset item (`Roles.Role`).
#[derive(Clone, Debug, Default)]
#[allow(dead_code)]
pub struct Role {
    pub key: String,
    pub regexp: bool,
    pub required: bool,
    pub count: i32,
    /// Accepted primitive types (`node`, `way`, `closedway`, `multipolygon`, `relation`);
    /// `None` means every type.
    pub types: Option<Vec<String>>,
    /// The JOSM search expression a member of this role must match.
    pub member_expression: Option<String>,
}

impl Role {
    pub fn is_role(&self, role: &str) -> bool {
        if self.regexp {
            // Java String.matches: the whole role must match the key regex.
            fancy_regex::Regex::new(&format!("^(?:{})$", self.key))
                .map(|regex| regex.is_match(role).unwrap_or(false))
                .unwrap_or(false)
        } else {
            self.key == role
        }
    }

    /// `Role.getValidCount`.
    pub fn valid_count(&self, count: i64) -> i64 {
        if self.count > 0 && !self.required {
            if count != 0 { self.count as i64 } else { 0 }
        } else if self.count > 0 {
            self.count as i64
        } else if !self.required {
            count
        } else if count != 0 {
            count
        } else {
            1
        }
    }
}

#[derive(Clone, Debug, Default)]
#[allow(dead_code)]
pub struct PresetIndex {
    /// Every key seen in a preset, with all its known values (possibly none).
    keys: HashMap<String, HashSet<String>>,
    presets: Vec<Preset>,
}

impl Preset {
    /// `TaggingPresetItem.matches(Collection<KeyedItem>, TagMap)`: at least one positive
    /// key match and no negative one.
    pub fn matches(&self, tags: &crate::osm::Tags) -> bool {
        let mut at_least_one_positive = false;
        for item in &self.items {
            let result = match item.item_type.as_str() {
                "text" | "combo" | "multiselect" | "check" | "key" => {
                    match item.match_type.as_deref().unwrap_or("none") {
                        "none" => None,
                        "key" => tags.contains_key(&item.key).then_some(true),
                        "key!" => Some(tags.contains_key(&item.key)),
                        "keyvalue" => (tags.contains_key(&item.key)
                            && tags
                                .get(&item.key)
                                .is_some_and(|value| item.values.iter().any(|v| v == value)))
                        .then_some(true),
                        "keyvalue!" => Some(
                            tags.contains_key(&item.key)
                                && tags
                                    .get(&item.key)
                                    .is_some_and(|value| item.values.iter().any(|v| v == value)),
                        ),
                        _ => None,
                    }
                }
                _ => None,
            };
            match result {
                Some(false) => return false,
                Some(true) => at_least_one_positive = true,
                None => {}
            }
        }
        at_least_one_positive
    }
}

impl PresetIndex {
    pub fn from_xml(xml: &str) -> PresetIndex {
        let root = match parse_xml(xml) {
            Some(root) => root,
            None => return PresetIndex::default(),
        };
        let mut chunks: HashMap<String, Element> = HashMap::new();
        collect_chunks(&root, &mut chunks);
        let mut index = PresetIndex::default();
        let mut preset_elements = Vec::new();
        collect_presets(&root, false, &mut preset_elements);
        for element in preset_elements {
            let preset = read_preset(element, &chunks, &mut index.keys);
            index.presets.push(preset);
        }
        index
    }

    pub fn is_empty(&self) -> bool {
        self.presets.is_empty() && self.keys.is_empty()
    }

    pub fn is_key_in_presets(&self, key: &str) -> bool {
        self.keys.contains_key(key)
    }

    pub fn preset_values(&self, key: &str) -> Option<&HashSet<String>> {
        self.keys.get(key)
    }

    pub fn is_tag_in_presets(&self, key: &str, value: &str) -> bool {
        self.keys
            .get(key)
            .is_some_and(|values| values.contains(value))
    }

    pub fn preset_keys(&self) -> impl Iterator<Item = &String> {
        self.keys.keys()
    }

    pub fn presets(&self) -> &[Preset] {
        &self.presets
    }
}

// ---------------------------------------------------------------------------------------
// XML
// ---------------------------------------------------------------------------------------

#[derive(Clone, Debug, Default)]
struct Element {
    name: String,
    attrs: HashMap<String, String>,
    children: Vec<Element>,
}

impl Element {
    fn attr(&self, name: &str) -> Option<&str> {
        self.attrs.get(name).map(String::as_str)
    }
}

/// A tiny XML reader: elements, attributes, comments and text; enough for preset files.
fn parse_xml(text: &str) -> Option<Element> {
    let mut stack: Vec<Element> = Vec::new();
    let mut root: Option<Element> = None;
    let mut rest = text;
    while let Some(start) = rest.find('<') {
        rest = &rest[start..];
        if rest.starts_with("<!--") {
            let end = rest.find("-->")?;
            rest = &rest[end + 3..];
            continue;
        }
        if rest.starts_with("<?") {
            let end = rest.find("?>")?;
            rest = &rest[end + 2..];
            continue;
        }
        if rest.starts_with("<!") {
            let end = rest.find('>')?;
            rest = &rest[end + 1..];
            continue;
        }
        if let Some(closing) = rest.strip_prefix("</") {
            let end = closing.find('>')?;
            let element = stack.pop()?;
            if let Some(parent) = stack.last_mut() {
                parent.children.push(element);
            } else {
                root = Some(element);
            }
            rest = &closing[end + 1..];
            continue;
        }
        let end = find_tag_end(rest)?;
        let tag = &rest[1..end];
        rest = &rest[end + 1..];
        let self_closing = tag.ends_with('/');
        let tag = tag.trim_end_matches('/');
        let (name, attrs_text) = match tag.find(char::is_whitespace) {
            Some(index) => (&tag[..index], &tag[index..]),
            None => (tag, ""),
        };
        let mut element = Element {
            name: name.to_string(),
            attrs: parse_attrs(attrs_text),
            children: Vec::new(),
        };
        if self_closing {
            if let Some(parent) = stack.last_mut() {
                parent.children.push(element);
            } else {
                root = Some(element);
            }
        } else {
            stack.push(std::mem::take(&mut element));
        }
    }
    root.or_else(|| stack.pop())
}

/// The index of the `>` ending an opening tag, ignoring `>` inside quoted attributes.
fn find_tag_end(text: &str) -> Option<usize> {
    let mut quote: Option<char> = None;
    for (index, c) in text.char_indices() {
        match quote {
            Some(q) => {
                if c == q {
                    quote = None;
                }
            }
            None => match c {
                '"' | '\'' => quote = Some(c),
                '>' => return Some(index),
                _ => {}
            },
        }
    }
    None
}

fn parse_attrs(text: &str) -> HashMap<String, String> {
    let mut attrs = HashMap::new();
    let mut chars = text.char_indices().peekable();
    while let Some((index, c)) = chars.next() {
        if !c.is_alphanumeric() && c != '_' && c != '-' && c != ':' {
            continue;
        }
        let name_start = index;
        let mut name_end = index + c.len_utf8();
        while let Some((next, c)) = chars.peek().copied() {
            if c.is_alphanumeric() || matches!(c, '_' | '-' | ':' | '.') {
                chars.next();
                name_end = next + c.len_utf8();
            } else {
                break;
            }
        }
        let name = &text[name_start..name_end];
        // Skip whitespace and '='.
        let mut quote = None;
        for (_, c) in chars.by_ref() {
            if c == '=' {
                break;
            }
        }
        let mut value = String::new();
        for (_, c) in chars.by_ref() {
            match quote {
                Some(q) => {
                    if c == q {
                        break;
                    }
                    value.push(c);
                }
                None => {
                    if c == '"' || c == '\'' {
                        quote = Some(c);
                    }
                }
            }
        }
        attrs.insert(name.to_string(), decode_entities(&value));
    }
    attrs
}

fn decode_entities(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

fn collect_chunks(element: &Element, chunks: &mut HashMap<String, Element>) {
    if element.name == "chunk" {
        if let Some(id) = element.attr("id") {
            chunks.insert(id.to_string(), element.clone());
        }
    }
    for child in &element.children {
        collect_chunks(child, chunks);
    }
}

/// A preset is a `<preset>` element or a top-level `<item name=... type=...>` (the built-in
/// presets file uses items). Nested items belong to their preset and are not collected.
fn collect_presets<'a>(element: &'a Element, inside: bool, out: &mut Vec<&'a Element>) {
    let is_preset = element.name == "preset"
        || (element.name == "item"
            && element.attr("type").is_some()
            && element.attr("name").is_some());
    if is_preset && !inside {
        out.push(element);
    }
    let inside = inside || is_preset;
    for child in &element.children {
        collect_presets(child, inside, out);
    }
}

fn read_preset(
    element: &Element,
    chunks: &HashMap<String, Element>,
    keys: &mut HashMap<String, HashSet<String>>,
) -> Preset {
    let mut preset = Preset {
        name: element.attr("name").unwrap_or_default().to_string(),
        types: split_types(element.attr("type").unwrap_or_default()),
        regions: split_regions(element.attr("region").unwrap_or_default()),
        exclude_regions: matches!(element.attr("exclude_region"), Some("true")),
        items: Vec::new(),
    };
    collect_items(element, chunks, &mut preset.items, keys);
    preset
}

fn split_types(text: &str) -> Vec<String> {
    text.split(',')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(str::to_string)
        .collect()
}

fn split_regions(text: &str) -> Vec<String> {
    text.split([',', ' ', '\t'])
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(str::to_string)
        .collect()
}

fn collect_items(
    element: &Element,
    chunks: &HashMap<String, Element>,
    items: &mut Vec<PresetItem>,
    keys: &mut HashMap<String, HashSet<String>>,
) {
    match element.name.as_str() {
        "reference" => {
            if let Some(chunk) = element.attr("ref").and_then(|id| chunks.get(id)) {
                for child in &chunk.children {
                    collect_items(child, chunks, items, keys);
                }
            }
        }
        "roles" => {
            let mut roles = Vec::new();
            for child in &element.children {
                if child.name != "role" {
                    continue;
                }
                let Some(key) = child.attr("key") else {
                    continue;
                };
                roles.push(Role {
                    key: key.to_string(),
                    regexp: child.attr("regexp") == Some("true"),
                    required: child.attr("requisite") == Some("required"),
                    count: child
                        .attr("count")
                        .and_then(|count| count.parse().ok())
                        .unwrap_or(0),
                    types: child.attr("type").map(|types| {
                        types
                            .split(',')
                            .map(str::trim)
                            .filter(|part| !part.is_empty())
                            .map(str::to_string)
                            .collect()
                    }),
                    member_expression: child.attr("member_expression").map(str::to_string),
                });
            }
            items.push(PresetItem {
                item_type: "roles".to_string(),
                roles,
                ..PresetItem::default()
            });
        }
        "text" | "combo" | "multiselect" | "check" | "key" => {
            let Some(key) = element.attr("key") else {
                return;
            };
            let values = item_values(element);
            let match_type = element.attr("match").map(str::to_string).or_else(|| {
                if element.name == "key" {
                    Some("keyvalue!".to_string())
                } else {
                    Some("none".to_string())
                }
            });
            let item = PresetItem {
                item_type: element.name.clone(),
                key: key.to_string(),
                values: values.clone(),
                match_type,
                roles: Vec::new(),
            };
            // Every keyed item registers its key, even with no values (`Text.getValues`
            // returns an empty collection, which still makes the key known).
            keys.entry(key.to_string()).or_default().extend(values);
            items.push(item);
            for child in &element.children {
                collect_items(child, chunks, items, keys);
            }
        }
        _ => {
            for child in &element.children {
                collect_items(child, chunks, items, keys);
            }
        }
    }
}

fn item_values(element: &Element) -> Vec<String> {
    let mut values = Vec::new();
    if let Some(list) = element.attr("values") {
        let delimiter = element.attr("delimiter").unwrap_or(",");
        for value in list.split(delimiter) {
            let value = value.trim();
            if !value.is_empty() {
                values.push(value.to_string());
            }
        }
    }
    for child in &element.children {
        if child.name == "list_entry" {
            if let Some(value) = child.attr("value") {
                values.push(value.to_string());
            }
        }
    }
    match element.name.as_str() {
        "check" if values.is_empty() => {
            let on = element.attr("value_on").unwrap_or("yes");
            values.push(on.to_string());
            if element.attr("disable_off") != Some("true") {
                values.push(element.attr("value_off").unwrap_or("no").to_string());
            }
        }
        "key" if values.is_empty() => {
            if let Some(value) = element.attr("value") {
                values.push(value.to_string());
            }
        }
        "text" if values.is_empty() => {
            if let Some(default) = element.attr("default") {
                if !default.is_empty() {
                    values.push(default.to_string());
                }
            }
        }
        _ => {}
    }
    values
}

#[cfg(test)]
mod tests {
    use super::*;

    const XML: &str = r#"<?xml version="1.0"?>
        <presets xmlns="http://josm.openstreetmap.de/tagging-preset-1.0">
          <chunk id="surface">
            <combo key="surface" values="paved,unpaved" />
          </chunk>
          <group name="Roads">
            <preset name="Highway" type="way,closedway">
              <item>
                <combo key="highway" values="residential,service">
                  <list_entry value="track" />
                </combo>
                <reference ref="surface" />
                <check key="oneway" />
                <text key="name" />
              </item>
            </preset>
            <preset name="Node thing" type="node">
              <key key="amenity" value="bench" />
            </preset>
          </group>
        </presets>"#;

    #[test]
    fn collects_keys_and_values() {
        let index = PresetIndex::from_xml(XML);
        assert!(index.is_key_in_presets("highway"));
        assert!(index.is_tag_in_presets("highway", "residential"));
        assert!(index.is_tag_in_presets("highway", "track"));
        assert!(index.is_tag_in_presets("surface", "paved"));
        assert!(index.is_tag_in_presets("oneway", "yes"));
        assert!(index.is_tag_in_presets("oneway", "no"));
        assert!(index.is_key_in_presets("name"));
        assert!(index.is_tag_in_presets("amenity", "bench"));
        assert!(!index.is_tag_in_presets("highway", "motorway"));
        assert!(!index.is_key_in_presets("building"));
    }

    #[test]
    fn reads_preset_types_and_names() {
        let index = PresetIndex::from_xml(XML);
        assert_eq!(index.presets().len(), 2);
        let highway = index
            .presets()
            .iter()
            .find(|preset| preset.name == "Highway")
            .expect("highway preset");
        assert_eq!(highway.types, vec!["way", "closedway"]);
        assert!(highway.items.iter().any(|item| item.key == "highway"));
    }

    #[test]
    fn parses_the_builtin_presets() {
        let index = PresetIndex::from_xml(include_str!(
            "../../../../resources/data/defaultpresets.xml"
        ));
        assert!(!index.is_empty());
        assert!(index.is_key_in_presets("highway"));
        assert!(index.is_tag_in_presets("highway", "residential"));
        assert!(index.is_key_in_presets("building"));
        assert!(index.presets().len() > 500, "{} presets", index.presets().len());
    }
}

// ---------------------------------------------------------------------------------------
// Search expressions (preset role member_expression)
// ---------------------------------------------------------------------------------------

/// A compiled JOSM search expression, reduced to the operators preset role
/// `member_expression`s use.
#[derive(Clone, Debug)]
pub enum SearchMatch {
    And(Box<SearchMatch>, Box<SearchMatch>),
    Or(Box<SearchMatch>, Box<SearchMatch>),
    Xor(Box<SearchMatch>, Box<SearchMatch>),
    Not(Box<SearchMatch>),
    /// `key=value`: `value` `*` means any value, an empty value means the key is missing.
    Exact { key: String, value: String },
    /// `key:value`: the value contains the text.
    KeyValue { key: String, value: String },
    /// A bare word: any key or value contains the text.
    Any(String),
    Always,
}

impl SearchMatch {
    pub fn matches(&self, tags: &crate::osm::Tags) -> bool {
        match self {
            SearchMatch::And(a, b) => a.matches(tags) && b.matches(tags),
            SearchMatch::Or(a, b) => a.matches(tags) || b.matches(tags),
            SearchMatch::Xor(a, b) => a.matches(tags) != b.matches(tags),
            SearchMatch::Not(a) => !a.matches(tags),
            SearchMatch::Exact { key, value } => {
                if value == "*" {
                    key == "*" || tags.contains_key(key)
                } else if value.is_empty() {
                    !tags.contains_key(key)
                } else {
                    tags.get(key).is_some_and(|tag| tag.contains(value.as_str()))
                }
            }
            SearchMatch::KeyValue { key, value } => {
                tags.get(key).is_some_and(|tag| tag.contains(value.as_str()))
            }
            SearchMatch::Any(text) => tags
                .iter()
                .any(|(key, value)| key.contains(text.as_str()) || value.contains(text.as_str())),
            SearchMatch::Always => true,
        }
    }
}

/// Compiles a JOSM search expression (the subset used by preset roles).
pub fn compile_search_expression(expression: &str) -> Option<SearchMatch> {
    let mut parser = SearchParser {
        chars: expression.chars().collect(),
        pos: 0,
    };
    parser.expression()
}

enum SearchItem {
    Match(SearchMatch),
    Operator(&'static str),
}

struct SearchParser {
    chars: Vec<char>,
    pos: usize,
}

impl SearchParser {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn skip_ws(&mut self) {
        while self.peek().is_some_and(char::is_whitespace) {
            self.pos += 1;
        }
    }

    fn consume_char(&mut self, expected: char) -> bool {
        self.skip_ws();
        if self.peek() == Some(expected) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn read_word(&mut self) -> Option<String> {
        self.skip_ws();
        if self.peek() == Some('"') {
            self.pos += 1;
            let mut word = String::new();
            while let Some(c) = self.peek() {
                self.pos += 1;
                if c == '"' {
                    break;
                }
                word.push(c);
            }
            return Some(word);
        }
        let mut word = String::new();
        while let Some(c) = self.peek() {
            if c.is_whitespace() || matches!(c, ':' | '(' | ')' | '|' | '^' | '=' | '~' | '?' | '<' | '>')
            {
                break;
            }
            word.push(c);
            self.pos += 1;
        }
        if word.is_empty() { None } else { Some(word) }
    }

    fn read_value(&mut self) -> Option<String> {
        self.read_word()
    }

    /// `SearchCompiler.parseExpression`: factors with OR/XOR/implicit AND are reduced from
    /// the end, so a later OR binds tighter than an earlier AND.
    fn expression(&mut self) -> Option<SearchMatch> {
        let mut items: Vec<SearchItem> = Vec::new();
        let mut pending: Option<&'static str> = None;
        loop {
            self.skip_ws();
            let Some(factor) = self.factor() else {
                break;
            };
            if let Some(operator) = pending.take() {
                items.push(SearchItem::Operator(operator));
            }
            items.push(SearchItem::Match(factor));
            self.skip_ws();
            if self.consume_char('|') || self.consume_keyword("or") {
                pending = Some("OR");
            } else if self.consume_char('^') || self.consume_keyword("xor") {
                pending = Some("XOR");
            } else {
                pending = Some("AND");
            }
        }
        let mut result: Option<SearchMatch> = None;
        let mut index = items.len() as isize - 1;
        while index >= 0 {
            match &items[index as usize] {
                SearchItem::Match(m) if result.is_none() => result = Some(m.clone()),
                SearchItem::Operator(operator) if index > 0 => {
                    let SearchItem::Match(factor) = &items[(index - 1) as usize] else {
                        index -= 1;
                        continue;
                    };
                    let right = result.clone().unwrap_or(SearchMatch::Always);
                    result = Some(match *operator {
                        "OR" => SearchMatch::Or(Box::new(factor.clone()), Box::new(right)),
                        "XOR" => SearchMatch::Xor(Box::new(factor.clone()), Box::new(right)),
                        _ => SearchMatch::And(Box::new(factor.clone()), Box::new(right)),
                    });
                    index -= 1;
                }
                _ => {}
            }
            index -= 1;
        }
        result
    }

    fn consume_keyword(&mut self, keyword: &str) -> bool {
        self.skip_ws();
        let mut index = self.pos;
        for expected in keyword.chars() {
            match self.chars.get(index) {
                Some(actual) if actual.to_ascii_lowercase() == expected => index += 1,
                _ => return false,
            }
        }
        // A keyword must end at a word boundary.
        if self
            .chars
            .get(index)
            .is_some_and(|c| !c.is_whitespace() && !matches!(c, '(' | ')'))
        {
            return false;
        }
        self.pos = index;
        true
    }

    fn factor(&mut self) -> Option<SearchMatch> {
        self.skip_ws();
        if self.consume_char('(') {
            let expression = self.expression();
            self.consume_char(')');
            return Some(expression.unwrap_or(SearchMatch::Always));
        }
        if self.consume_char('-') {
            return Some(SearchMatch::Not(Box::new(self.factor()?)));
        }
        let key = self.read_word()?;
        self.skip_ws();
        if self.consume_char('=') {
            let value = self.read_value().unwrap_or_default();
            return Some(SearchMatch::Exact { key, value });
        }
        if self.consume_char('~') {
            let value = self.read_value().unwrap_or_default();
            return Some(SearchMatch::Exact { key, value });
        }
        if self.consume_char(':') {
            return Some(match self.read_value() {
                None => SearchMatch::Exact { key, value: "*".to_string() },
                Some(value) => SearchMatch::KeyValue { key, value },
            });
        }
        if self.consume_char('?') {
            return Some(SearchMatch::Always);
        }
        Some(SearchMatch::Any(key))
    }
}
