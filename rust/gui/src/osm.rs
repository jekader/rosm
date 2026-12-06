//! A small OSM data model and OSM XML reader.
//!
//! This is the first slice of Wave 2/3: enough of the model for the headless `validate`
//! command to read an `.osm` file, run tests over it, and write the MapRoulette GeoJSON.
//! It deliberately mirrors the parts of JOSM's model the observable behaviour depends on:
//! ordered tags, local (negative) ids, and ways that keep their node order.
//!
//! The reader is a hand-written scanner rather than a full XML stack: OSM XML is a flat
//! element stream of `node`/`way`/`relation` with `nd`/`tag`/`member` children, and the
//! original (StAX) reader only looks at those elements too. Keeping it dependency-free also
//! keeps the port buildable without network access.
//!
//! Copied into the GUI crate from `rust/app/src/osm.rs` (the GUI crate does not depend on
//! the app crate); the GUI uses only part of the model, hence the dead-code allowance.

#![allow(dead_code)]

use std::io;
use std::path::Path;

/// Tags in insertion order (JOSM's `TagMap` preserves the order keys were first put in,
/// which the GeoJSON writer exposes as the property order).
#[derive(Clone, Debug, Default)]
pub struct Tags(Vec<(String, String)>);

impl Tags {
    pub fn new() -> Self {
        Self(Vec::new())
    }

    /// Puts a tag. A repeated key keeps its original position and takes the new value.
    pub fn put(&mut self, key: impl Into<String>, value: impl Into<String>) {
        let key = key.into();
        let value = value.into();
        if let Some(slot) = self.0.iter_mut().find(|(k, _)| *k == key) {
            slot.1 = value;
        } else {
            self.0.push((key, value));
        }
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.0
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    pub fn contains_key(&self, key: &str) -> bool {
        self.get(key).is_some()
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        self.0.iter().map(|(k, v)| (k.as_str(), v.as_str()))
    }
}

#[derive(Clone, Debug)]
pub struct Node {
    pub id: i64,
    pub lon: f64,
    pub lat: f64,
    pub tags: Tags,
}

#[derive(Clone, Debug)]
pub struct Way {
    pub id: i64,
    pub nodes: Vec<i64>,
    pub tags: Tags,
}

#[derive(Clone, Debug)]
#[allow(dead_code)]
pub struct Relation {
    pub id: i64,
    /// (type, id, role) in member order.
    pub members: Vec<(String, i64, String)>,
    pub tags: Tags,
}

#[derive(Clone, Debug, Default)]
pub struct DataSet {
    /// Insertion order, which is the order JOSM visits primitives in.
    pub nodes: Vec<Node>,
    pub ways: Vec<Way>,
    pub relations: Vec<Relation>,
}

/// A reference to one OSM primitive, used for selection and the inspector.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PrimitiveRef {
    Node(i64),
    Way(i64),
    Relation(i64),
}

impl PrimitiveRef {
    /// Lower-case primitive kind, as used in OSM XML and the CLI.
    pub fn kind(self) -> &'static str {
        match self {
            Self::Node(_) => "node",
            Self::Way(_) => "way",
            Self::Relation(_) => "relation",
        }
    }

    pub fn id(self) -> i64 {
        match self {
            Self::Node(id) | Self::Way(id) | Self::Relation(id) => id,
        }
    }

    /// Human-readable name, e.g. `Way -103749`.
    pub fn label(self) -> String {
        let kind = match self {
            Self::Node(_) => "Node",
            Self::Way(_) => "Way",
            Self::Relation(_) => "Relation",
        };
        format!("{kind} {}", self.id())
    }

    /// Parses `node:-1`, `way/-1` or `relation:2` (kind is case-insensitive).
    pub fn parse(text: &str) -> Option<Self> {
        let (kind, id) = text.trim().split_once([':', '/'])?;
        let id: i64 = id.trim().parse().ok()?;
        match kind.trim().to_ascii_lowercase().as_str() {
            "node" => Some(Self::Node(id)),
            "way" => Some(Self::Way(id)),
            "relation" => Some(Self::Relation(id)),
            _ => None,
        }
    }
}

impl DataSet {
    pub fn node(&self, id: i64) -> Option<&Node> {
        self.nodes.iter().find(|n| n.id == id)
    }

    pub fn way(&self, id: i64) -> Option<&Way> {
        self.ways.iter().find(|w| w.id == id)
    }

    pub fn relation(&self, id: i64) -> Option<&Relation> {
        self.relations.iter().find(|r| r.id == id)
    }
}

impl Way {
    pub fn is_closed(&self) -> bool {
        self.nodes.len() >= 3 && self.nodes.first() == self.nodes.last()
    }

    /// JOSM's `Way.isArea()`: a closed way of at least four nodes with at least three
    /// distinct nodes. This is purely geometric.
    pub fn is_area(&self) -> bool {
        if self.nodes.len() < 4 || !self.is_closed() {
            return false;
        }
        let first = self.nodes[0];
        let mut distinct: Option<i64> = None;
        for &id in &self.nodes[1..self.nodes.len() - 1] {
            if id == first {
                continue;
            }
            match distinct {
                None => distinct = Some(id),
                Some(d) if d != id => return true,
                Some(_) => {}
            }
        }
        false
    }

    /// The area keys of JOSM's default map style, as far as the GeoJSON writer's
    /// `ElemStyles.hasAreaElemStyle` matters here. Full map-style evaluation belongs to a
    /// later wave; this covers the way-backed features the validator emits.
    pub fn has_area_style(&self) -> bool {
        const AREA_KEYS: &[&str] = &[
            "building",
            "building:part",
            "landuse",
            "leisure",
            "natural",
            "amenity",
            "shop",
            "tourism",
            "place",
            "area:highway",
            "man_made",
            "cemetery",
            "military",
            "power",
            "public_transport",
            "room",
            "ruins",
            "water",
            "waterway",
            "boundary",
        ];
        if self.tags.get("area").is_some_and(|v| v == "no") {
            return false;
        }
        AREA_KEYS.iter().any(|key| self.tags.contains_key(key))
    }
}

/// Parses an OSM XML file.
pub fn parse_file(path: &Path) -> io::Result<DataSet> {
    let bytes = std::fs::read(path)?;
    let text =
        String::from_utf8(bytes).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    Ok(parse_str(&text))
}

enum Current {
    Node(Node),
    Way(Way),
    Relation(Relation),
}

/// Parses OSM XML held in a string.
pub fn parse_str(text: &str) -> DataSet {
    let mut ds = DataSet::default();
    let mut current: Option<Current> = None;
    let mut scanner = Scanner {
        bytes: text.as_bytes(),
        pos: 0,
    };
    while let Some(element) = scanner.next_element() {
        if element.closing {
            match (&element.name[..], current.take()) {
                ("node", Some(Current::Node(node))) => ds.nodes.push(node),
                ("way", Some(Current::Way(way))) => ds.ways.push(way),
                ("relation", Some(Current::Relation(relation))) => ds.relations.push(relation),
                (_, other) => current = other,
            }
            continue;
        }
        match element.name.as_str() {
            "node" => {
                if let Some(node) = node_from(&element) {
                    if element.self_closing {
                        ds.nodes.push(node);
                    } else {
                        current = Some(Current::Node(node));
                    }
                }
            }
            "way" => {
                let way = Way {
                    id: attr_i64(&element, "id").unwrap_or(0),
                    nodes: Vec::new(),
                    tags: Tags::new(),
                };
                if element.self_closing {
                    ds.ways.push(way);
                } else {
                    current = Some(Current::Way(way));
                }
            }
            "relation" => {
                let relation = Relation {
                    id: attr_i64(&element, "id").unwrap_or(0),
                    members: Vec::new(),
                    tags: Tags::new(),
                };
                if element.self_closing {
                    ds.relations.push(relation);
                } else {
                    current = Some(Current::Relation(relation));
                }
            }
            "tag" => {
                let (Some(k), Some(v)) = (attr(&element, "k"), attr(&element, "v")) else {
                    continue;
                };
                let tags = match current.as_mut() {
                    Some(Current::Node(n)) => &mut n.tags,
                    Some(Current::Way(w)) => &mut w.tags,
                    Some(Current::Relation(r)) => &mut r.tags,
                    None => continue,
                };
                tags.put(unescape(k), unescape(v));
            }
            "nd" => {
                if let (Some(Current::Way(w)), Some(reference)) =
                    (current.as_mut(), attr_i64(&element, "ref"))
                {
                    w.nodes.push(reference);
                }
            }
            "member" => {
                if let Some(Current::Relation(r)) = current.as_mut() {
                    let kind = attr(&element, "type").unwrap_or("").to_string();
                    let id = attr_i64(&element, "ref").unwrap_or(0);
                    let role = attr(&element, "role").unwrap_or("").to_string();
                    r.members.push((kind, id, role));
                }
            }
            _ => {}
        }
    }
    ds
}

fn node_from(element: &Element) -> Option<Node> {
    Some(Node {
        id: attr_i64(element, "id")?,
        lon: attr(element, "lon")?.parse().ok()?,
        lat: attr(element, "lat")?.parse().ok()?,
        tags: Tags::new(),
    })
}

fn attr<'a>(element: &'a Element, name: &str) -> Option<&'a str> {
    element
        .attrs
        .iter()
        .find(|(k, _)| k == name)
        .map(|(_, v)| v.as_str())
}

fn attr_i64(element: &Element, name: &str) -> Option<i64> {
    attr(element, name)?.parse().ok()
}

struct Element {
    name: String,
    attrs: Vec<(String, String)>,
    closing: bool,
    self_closing: bool,
}

struct Scanner<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Scanner<'a> {
    fn next_element(&mut self) -> Option<Element> {
        loop {
            while self.pos < self.bytes.len() && self.bytes[self.pos] != b'<' {
                self.pos += 1;
            }
            if self.pos >= self.bytes.len() {
                return None;
            }
            self.pos += 1; // '<'
            if self.starts_with(b"?") {
                self.skip_past(b"?>");
                continue;
            }
            if self.starts_with(b"!") {
                if self.starts_with(b"!--") {
                    self.skip_past(b"-->");
                } else {
                    self.skip_past(b">");
                }
                continue;
            }
            break;
        }
        let closing = self.starts_with(b"/");
        if closing {
            self.pos += 1;
        }
        let name = self.read_name();
        let mut attrs = Vec::new();
        let mut self_closing = false;
        loop {
            self.skip_space();
            if self.pos >= self.bytes.len() {
                break;
            }
            if self.bytes[self.pos] == b'>' {
                self.pos += 1;
                break;
            }
            if self.bytes[self.pos] == b'/' && self.bytes.get(self.pos + 1) == Some(&b'>') {
                self.pos += 2;
                self_closing = true;
                break;
            }
            let key = self.read_name();
            self.skip_space();
            if self.bytes.get(self.pos) != Some(&b'=') {
                continue;
            }
            self.pos += 1;
            self.skip_space();
            let quote = match self.bytes.get(self.pos) {
                Some(&q) if q == b'"' || q == b'\'' => {
                    self.pos += 1;
                    q
                }
                _ => continue,
            };
            let start = self.pos;
            while self.pos < self.bytes.len() && self.bytes[self.pos] != quote {
                self.pos += 1;
            }
            let value = String::from_utf8_lossy(&self.bytes[start..self.pos]).into_owned();
            if self.pos < self.bytes.len() {
                self.pos += 1;
            }
            attrs.push((key, value));
        }
        Some(Element {
            name,
            attrs,
            closing,
            self_closing,
        })
    }

    fn starts_with(&self, needle: &[u8]) -> bool {
        self.bytes[self.pos..].starts_with(needle)
    }

    fn skip_past(&mut self, needle: &[u8]) {
        while self.pos < self.bytes.len() {
            if self.bytes[self.pos..].starts_with(needle) {
                self.pos += needle.len();
                return;
            }
            self.pos += 1;
        }
    }

    fn skip_space(&mut self) {
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }

    fn read_name(&mut self) -> String {
        let start = self.pos;
        while self.pos < self.bytes.len()
            && !self.bytes[self.pos].is_ascii_whitespace()
            && !matches!(self.bytes[self.pos], b'=' | b'>' | b'/')
        {
            self.pos += 1;
        }
        String::from_utf8_lossy(&self.bytes[start..self.pos]).into_owned()
    }
}

/// Decodes the XML entities used in OSM files.
fn unescape(value: &str) -> String {
    if !value.contains('&') {
        return value.to_string();
    }
    let mut out = String::with_capacity(value.len());
    let mut rest = value;
    while let Some(index) = rest.find('&') {
        out.push_str(&rest[..index]);
        rest = &rest[index..];
        let Some(end) = rest.find(';') else {
            out.push_str(rest);
            return out;
        };
        let entity = &rest[1..end];
        match entity {
            "amp" => out.push('&'),
            "lt" => out.push('<'),
            "gt" => out.push('>'),
            "quot" => out.push('"'),
            "apos" => out.push('\''),
            _ if entity.starts_with("#x") || entity.starts_with("#X") => {
                if let Ok(code) = u32::from_str_radix(&entity[2..], 16) {
                    if let Some(c) = char::from_u32(code) {
                        out.push(c);
                    }
                }
            }
            _ if entity.starts_with('#') => {
                if let Ok(code) = entity[1..].parse::<u32>() {
                    if let Some(c) = char::from_u32(code) {
                        out.push(c);
                    }
                }
            }
            _ => {
                out.push('&');
                out.push_str(entity);
                out.push(';');
            }
        }
        rest = &rest[end + 1..];
    }
    out.push_str(rest);
    out
}

/// Builds a node-id index once, for callers that look up many nodes.
#[allow(dead_code)]
pub fn node_index(ds: &DataSet) -> std::collections::HashMap<i64, usize> {
    ds.nodes
        .iter()
        .enumerate()
        .map(|(i, node)| (node.id, i))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_nodes_ways_and_tags_in_order() {
        let ds = parse_str(
            r#"<?xml version='1.0'?><osm version='0.6'>
              <node id='-1' lat='1.5' lon='2.5'><tag k='name' v='a'/><tag k='ref' v='b'/></node>
              <way id='-2'><nd ref='-1'/><nd ref='-3'/><tag k='building' v='yes'/></way>
            </osm>"#,
        );
        assert_eq!(ds.nodes.len(), 1);
        assert_eq!(ds.nodes[0].lat, 1.5);
        assert_eq!(
            ds.nodes[0].tags.iter().collect::<Vec<_>>(),
            vec![("name", "a"), ("ref", "b")]
        );
        assert_eq!(ds.ways[0].nodes, vec![-1, -3]);
        assert!(ds.ways[0].tags.get("building") == Some("yes"));
    }

    #[test]
    fn decodes_entities() {
        assert_eq!(unescape("a&amp;b&#65;&#x42;"), "a&bAB");
    }

    #[test]
    fn primitive_refs_parse_and_label() {
        assert_eq!(PrimitiveRef::parse("node:-1"), Some(PrimitiveRef::Node(-1)));
        assert_eq!(
            PrimitiveRef::parse("WAY/-103749"),
            Some(PrimitiveRef::Way(-103749))
        );
        assert_eq!(
            PrimitiveRef::parse(" relation:7 "),
            Some(PrimitiveRef::Relation(7))
        );
        assert_eq!(PrimitiveRef::parse("area:1"), None);
        assert_eq!(PrimitiveRef::parse("node:not-an-id"), None);
        assert_eq!(PrimitiveRef::Way(5).label(), "Way 5");
        assert_eq!(PrimitiveRef::Node(5).kind(), "node");
        assert_eq!(PrimitiveRef::Relation(5).id(), 5);
    }
}
