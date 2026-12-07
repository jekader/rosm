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
    /// `text`, `combo`, `multiselect`, `check` or `key`.
    pub item_type: String,
    pub key: String,
    pub values: Vec<String>,
    /// `match` attribute: `none`, `key`, `keyvalue`, …
    pub match_type: Option<String>,
}

#[derive(Clone, Debug, Default)]
#[allow(dead_code)]
pub struct PresetIndex {
    /// Every key seen in a preset, with all its known values (possibly none).
    keys: HashMap<String, HashSet<String>>,
    presets: Vec<Preset>,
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
        "text" | "combo" | "multiselect" | "check" | "key" => {
            let Some(key) = element.attr("key") else {
                return;
            };
            let values = item_values(element);
            let item = PresetItem {
                item_type: element.name.clone(),
                key: key.to_string(),
                values: values.clone(),
                match_type: element.attr("match").map(str::to_string),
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
