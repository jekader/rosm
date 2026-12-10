//! OSM XML reader and writer.
//!
//! The reader is a flat element scanner (OSM XML is a stream of `node`/`way`/`relation` with
//! `nd`/`tag`/`member` children) so the core has no XML dependency. The writer follows
//! JOSM's `OsmWriter` layout: `<?xml ...?>`, `<osm version='0.6' upload='never'
//! generator='JOSM'>`, nodes/ways/relations sorted with JOSM's id comparator, tags sorted by
//! key and XML-escaped values.

use std::io;
use std::path::Path;

use crate::model::{
    Bounds, DataSet, Member, Node, OsmMeta, Relation, Tags, Way, by_id, format_coord,
};

/// Parses an OSM XML file.
pub fn read_file(path: &Path) -> io::Result<DataSet> {
    Ok(read_file_ordered(path)?.0)
}

/// A primitive reference in the order it appeared in the file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrimitiveRef {
    Node(i64),
    Way(i64),
    Relation(i64),
}

/// Parses an OSM XML file and keeps the document order of its primitives, for callers whose
/// model is order-sensitive (the app's validator visits primitives in file order).
pub fn read_file_ordered(path: &Path) -> io::Result<(DataSet, Vec<PrimitiveRef>)> {
    let bytes = std::fs::read(path)?;
    let text = String::from_utf8(bytes)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    Ok(parse_str_ordered(&text))
}

/// Writes an OSM XML file using JOSM's writer conventions.
pub fn write_file(path: &Path, data: &DataSet) -> io::Result<()> {
    std::fs::write(path, write_string(data))
}

pub fn write_string(data: &DataSet) -> String {
    let mut out = String::new();
    out.push_str("<?xml version='1.0' encoding='UTF-8'?>\n");
    out.push_str("<osm version='0.6' generator='JOSM'>\n");
    if let Some(bounds) = data.bounds {
        out.push_str("  <bounds minlat='");
        out.push_str(&format_coord(bounds.min_lat));
        out.push_str("' minlon='");
        out.push_str(&format_coord(bounds.min_lon));
        out.push_str("' maxlat='");
        out.push_str(&format_coord(bounds.max_lat));
        out.push_str("' maxlon='");
        out.push_str(&format_coord(bounds.max_lon));
        out.push_str("' />\n");
    }

    let mut nodes: Vec<&Node> = data.nodes.values().collect();
    nodes.sort_by(|a, b| by_id(*a, *b));
    for node in nodes {
        if !should_write(node.id, node.deleted) {
            continue;
        }
        write_node(&mut out, node);
    }

    let mut ways: Vec<&Way> = data.ways.values().collect();
    ways.sort_by(|a, b| by_id(*a, *b));
    for way in ways {
        if !should_write(way.id, way.deleted) {
            continue;
        }
        write_way(&mut out, way);
    }

    let mut relations: Vec<&Relation> = data.relations.values().collect();
    relations.sort_by(|a, b| by_id(*a, *b));
    for relation in relations {
        if !should_write(relation.id, relation.deleted) {
            continue;
        }
        write_relation(&mut out, relation);
    }

    out.push_str("</osm>\n");
    out
}

/// JOSM's `OsmWriter.shouldWrite`: never write a new primitive that has been deleted; write
/// existing deleted primitives with `action='delete'`.
fn should_write(id: i64, deleted: bool) -> bool {
    if id < 0 { !deleted } else { true }
}

fn write_common(
    out: &mut String,
    name: &str,
    id: i64,
    meta: &OsmMeta,
    deleted: bool,
    modified: bool,
) {
    out.push_str("  <");
    out.push_str(name);
    out.push_str(" id='");
    out.push_str(&id.to_string());
    out.push('\'');
    if deleted {
        out.push_str(" action='delete'");
    } else if modified {
        out.push_str(" action='modify'");
    }
    if let Some(timestamp) = &meta.timestamp {
        out.push_str(" timestamp='");
        out.push_str(&escape(timestamp));
        out.push('\'');
    }
    if let Some(uid) = meta.uid {
        out.push_str(" uid='");
        out.push_str(&uid.to_string());
        out.push('\'');
    }
    if let Some(user) = &meta.user {
        out.push_str(" user='");
        out.push_str(&escape(user));
        out.push('\'');
    }
    if meta.version != 0 {
        out.push_str(" version='");
        out.push_str(&meta.version.to_string());
        out.push('\'');
    }
    if let Some(changeset) = meta.changeset {
        out.push_str(" changeset='");
        out.push_str(&changeset.to_string());
        out.push('\'');
    }
}

fn write_node(out: &mut String, node: &Node) {
    write_common(
        out,
        "node",
        node.id,
        &node.meta,
        node.deleted,
        node.modified,
    );
    out.push_str(" lat='");
    out.push_str(&format_coord(node.lat));
    out.push_str("' lon='");
    out.push_str(&format_coord(node.lon));
    out.push('\'');
    write_tags(out, "node", &node.tags, true);
}

fn write_way(out: &mut String, way: &Way) {
    write_common(out, "way", way.id, &way.meta, way.deleted, way.modified);
    out.push_str(">\n");
    for node in &way.nodes {
        out.push_str("    <nd ref='");
        out.push_str(&node.to_string());
        out.push_str("' />\n");
    }
    write_tags(out, "way", &way.tags, false);
}

fn write_relation(out: &mut String, relation: &Relation) {
    write_common(
        out,
        "relation",
        relation.id,
        &relation.meta,
        relation.deleted,
        relation.modified,
    );
    out.push_str(">\n");
    for member in &relation.members {
        out.push_str("    <member type='");
        out.push_str(&escape(&member.kind));
        out.push_str("' ref='");
        out.push_str(&member.id.to_string());
        out.push_str("' role='");
        out.push_str(&escape(&member.role));
        out.push_str("' />\n");
    }
    write_tags(out, "relation", &relation.tags, false);
}

/// `tag_open` is true when the caller has not opened the element's body yet (nodes). When the
/// primitive has no tags a node stays self-closing; ways/relations already printed `>`.
fn write_tags(out: &mut String, name: &str, tags: &Tags, tag_open: bool) {
    if tags.is_empty() {
        if tag_open {
            out.push_str(" />\n");
        } else {
            out.push_str("  </");
            out.push_str(name);
            out.push_str(">\n");
        }
        return;
    }
    if tag_open {
        out.push_str(">\n");
    }
    for (key, value) in tags.sorted() {
        out.push_str("    <tag k='");
        out.push_str(&escape(key));
        out.push_str("' v='");
        out.push_str(&escape(value));
        out.push_str("' />\n");
    }
    out.push_str("  </");
    out.push_str(name);
    out.push_str(">\n");
}

/// Parses OSM XML held in a string.
pub fn parse_str(text: &str) -> DataSet {
    parse_bytes(text.as_bytes())
}

/// Parses OSM XML held in bytes, without requiring a full UTF-8 `String`.
///
/// The scanner already walks bytes, so a large map download can go from the
/// socket straight into a [`DataSet`] instead of failing on a decoding limit.
pub fn parse_bytes(bytes: &[u8]) -> DataSet {
    parse_bytes_ordered(bytes).0
}

/// Parses OSM XML and records the document order of nodes, ways and relations.
pub fn parse_str_ordered(text: &str) -> (DataSet, Vec<PrimitiveRef>) {
    parse_bytes_ordered(text.as_bytes())
}

/// [`parse_str_ordered`] over raw bytes.
pub fn parse_bytes_ordered(bytes: &[u8]) -> (DataSet, Vec<PrimitiveRef>) {
    let mut data = DataSet::default();
    let mut order = Vec::new();
    let mut current: Option<Current> = None;
    let mut scanner = Scanner { bytes, pos: 0 };
    while let Some(element) = scanner.next_element() {
        if element.closing {
            match (element.name, current.take()) {
                ("node", Some(Current::Node(node))) => {
                    order.push(PrimitiveRef::Node(node.id));
                    data.insert_node(node);
                }
                ("way", Some(Current::Way(way))) => {
                    order.push(PrimitiveRef::Way(way.id));
                    data.insert_way(way);
                }
                ("relation", Some(Current::Relation(relation))) => {
                    order.push(PrimitiveRef::Relation(relation.id));
                    data.insert_relation(relation);
                }
                (_, other) => current = other,
            }
            continue;
        }
        match element.name {
            "bounds" => {
                let number = |name| attr(&element, name).and_then(|value| value.parse().ok());
                if let (Some(min_lat), Some(min_lon), Some(max_lat), Some(max_lon)) = (
                    number("minlat"),
                    number("minlon"),
                    number("maxlat"),
                    number("maxlon"),
                ) {
                    data.bounds = Some(Bounds {
                        min_lat,
                        min_lon,
                        max_lat,
                        max_lon,
                    });
                }
            }
            "node" => {
                if let Some(node) = node_from(&element) {
                    if element.self_closing {
                        order.push(PrimitiveRef::Node(node.id));
                        data.insert_node(node);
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
                    meta: meta_from(&element),
                    deleted: is_deleted(&element),
                    modified: attr(&element, "action") == Some("modify"),
                };
                if element.self_closing {
                    order.push(PrimitiveRef::Way(way.id));
                    data.insert_way(way);
                } else {
                    current = Some(Current::Way(way));
                }
            }
            "relation" => {
                let relation = Relation {
                    id: attr_i64(&element, "id").unwrap_or(0),
                    members: Vec::new(),
                    tags: Tags::new(),
                    meta: meta_from(&element),
                    deleted: is_deleted(&element),
                    modified: attr(&element, "action") == Some("modify"),
                };
                if element.self_closing {
                    order.push(PrimitiveRef::Relation(relation.id));
                    data.insert_relation(relation);
                } else {
                    current = Some(Current::Relation(relation));
                }
            }
            "tag" => {
                let (Some(key), Some(value)) = (attr(&element, "k"), attr(&element, "v")) else {
                    continue;
                };
                let tags = match current.as_mut() {
                    Some(Current::Node(node)) => &mut node.tags,
                    Some(Current::Way(way)) => &mut way.tags,
                    Some(Current::Relation(relation)) => &mut relation.tags,
                    None => continue,
                };
                tags.put(unescape(key), unescape(value));
            }
            "nd" => {
                if let (Some(Current::Way(way)), Some(reference)) =
                    (current.as_mut(), attr_i64(&element, "ref"))
                {
                    way.nodes.push(reference);
                }
            }
            "member" => {
                if let Some(Current::Relation(relation)) = current.as_mut() {
                    relation.members.push(Member {
                        kind: attr(&element, "type").unwrap_or("").to_string(),
                        id: attr_i64(&element, "ref").unwrap_or(0),
                        role: attr(&element, "role").unwrap_or("").to_string(),
                    });
                }
            }
            _ => {}
        }
    }
    for reference in &order {
        match reference {
            PrimitiveRef::Node(id) => data.node_order.push_back(*id),
            PrimitiveRef::Way(id) => data.way_order.push_back(*id),
            PrimitiveRef::Relation(id) => data.relation_order.push_back(*id),
        }
    }
    (data, order)
}

enum Current {
    Node(Node),
    Way(Way),
    Relation(Relation),
}

fn node_from(element: &Element<'_>) -> Option<Node> {
    Some(Node {
        id: attr_i64(element, "id")?,
        lat: attr(element, "lat")?.parse().ok()?,
        lon: attr(element, "lon")?.parse().ok()?,
        tags: Tags::new(),
        meta: meta_from(element),
        deleted: is_deleted(element),
        modified: attr(element, "action") == Some("modify"),
    })
}

fn is_deleted(element: &Element<'_>) -> bool {
    attr(element, "action") == Some("delete") || attr(element, "visible") == Some("false")
}

fn meta_from(element: &Element<'_>) -> OsmMeta {
    OsmMeta {
        version: attr(element, "version")
            .and_then(|value| value.parse().ok())
            .unwrap_or(0),
        visible: attr(element, "visible") != Some("false"),
        timestamp: attr(element, "timestamp").map(str::to_string),
        user: attr(element, "user").map(unescape),
        uid: attr(element, "uid").and_then(|value| value.parse().ok()),
        changeset: attr(element, "changeset").and_then(|value| value.parse().ok()),
    }
}

fn attr<'a>(element: &Element<'a>, name: &str) -> Option<&'a str> {
    element
        .attrs
        .iter()
        .find(|(key, _)| *key == name)
        .map(|(_, value)| *value)
}

fn attr_i64(element: &Element, name: &str) -> Option<i64> {
    attr(element, name)?.parse().ok()
}

/// One XML element as the flat scanner sees it. Shared with the API client,
/// which parses the small XML documents the OSM server returns (diffResult,
/// changesets, notes) with the same scanner as OSM files.
pub(crate) struct Element<'a> {
    pub(crate) name: &'a str,
    pub(crate) attrs: Vec<(&'a str, &'a str)>,
    pub(crate) closing: bool,
    pub(crate) self_closing: bool,
}

impl Element<'_> {
    pub(crate) fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(key, _)| *key == name)
            .map(|(_, value)| *value)
    }
}

pub(crate) struct Scanner<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Scanner<'a> {
    pub(crate) fn new(text: &'a str) -> Self {
        Self {
            bytes: text.as_bytes(),
            pos: 0,
        }
    }

    /// The text between the current position and the next element, for
    /// elements whose content is character data (`<text>` in a note comment).
    pub(crate) fn text(&mut self) -> &'a str {
        let start = self.pos;
        while self.pos < self.bytes.len() && self.bytes[self.pos] != b'<' {
            self.pos += 1;
        }
        std::str::from_utf8(&self.bytes[start..self.pos]).unwrap_or("")
    }

    pub(crate) fn next_element(&mut self) -> Option<Element<'a>> {
        let bytes: &'a [u8] = self.bytes;
        loop {
            while self.pos < bytes.len() && bytes[self.pos] != b'<' {
                self.pos += 1;
            }
            if self.pos >= bytes.len() {
                return None;
            }
            self.pos += 1;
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
            if self.pos >= bytes.len() {
                break;
            }
            if bytes[self.pos] == b'>' {
                self.pos += 1;
                break;
            }
            if bytes[self.pos] == b'/' && bytes.get(self.pos + 1) == Some(&b'>') {
                self.pos += 2;
                self_closing = true;
                break;
            }
            let key = self.read_name();
            self.skip_space();
            if bytes.get(self.pos) != Some(&b'=') {
                continue;
            }
            self.pos += 1;
            self.skip_space();
            let quote = match bytes.get(self.pos) {
                Some(&quote) if quote == b'"' || quote == b'\'' => {
                    self.pos += 1;
                    quote
                }
                _ => continue,
            };
            let start = self.pos;
            while self.pos < bytes.len() && bytes[self.pos] != quote {
                self.pos += 1;
            }
            let value = std::str::from_utf8(&bytes[start..self.pos]).unwrap_or("");
            if self.pos < bytes.len() {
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

    fn read_name(&mut self) -> &'a str {
        let bytes: &'a [u8] = self.bytes;
        let start = self.pos;
        while self.pos < bytes.len()
            && !bytes[self.pos].is_ascii_whitespace()
            && !matches!(bytes[self.pos], b'=' | b'>' | b'/')
        {
            self.pos += 1;
        }
        std::str::from_utf8(&bytes[start..self.pos]).unwrap_or("")
    }
}

/// Decodes XML entities used in OSM files.
pub fn unescape(value: &str) -> String {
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
                if let Ok(code) = u32::from_str_radix(&entity[2..], 16)
                    && let Some(character) = char::from_u32(code)
                {
                    out.push(character);
                }
            }
            _ if entity.starts_with('#') => {
                if let Ok(code) = entity[1..].parse::<u32>()
                    && let Some(character) = char::from_u32(code)
                {
                    out.push(character);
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

/// Encodes a string like JOSM's `XmlWriter.encode`.
pub fn escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            '&' => out.push_str("&amp;"),
            '\n' => out.push_str("&#xA;"),
            '\r' => out.push_str("&#xD;"),
            '\t' => out.push_str("&#x9;"),
            _ => out.push(character),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"<?xml version='1.0' encoding='UTF-8'?>
<osm version='0.6' upload='never' generator='JOSM'>
  <node id='100' version='1' lat='10.0' lon='20.0'><tag k='name' v='A &amp; B' /></node>
  <node id='101' version='1' lat='10.1' lon='20.1' />
  <way id='200' version='1'><nd ref='100' /><nd ref='101' /><tag k='highway' v='path' /></way>
  <relation id='300' version='1'><member type='way' ref='200' role='outer' /><tag k='type' v='multipolygon' /></relation>
</osm>
"#;

    #[test]
    fn parses_and_round_trips() {
        let data = parse_str(SAMPLE);
        assert_eq!(data.nodes.len(), 2);
        assert_eq!(data.way(200).unwrap().nodes, vec![100, 101]);
        assert_eq!(data.relation(300).unwrap().members[0].role, "outer");
        assert_eq!(data.node(100).unwrap().tags.get("name"), Some("A & B"));

        let written = write_string(&data);
        let reparsed = parse_str(&written);
        assert_eq!(
            crate::dump::dump_data(&data),
            crate::dump::dump_data(&reparsed)
        );
        assert!(written.contains("<tag k='name' v='A &amp; B' />"));
    }

    #[test]
    fn reads_and_writes_bounds() {
        let data = parse_str(
            "<osm version='0.6'><bounds minlat='1.5' minlon='2.5' maxlat='3.5' maxlon='4.5'/>\
             <node id='1' lat='2' lon='3'/></osm>",
        );
        let bounds = data.bounds.expect("bounds");
        assert_eq!((bounds.min_lat, bounds.min_lon), (1.5, 2.5));
        assert_eq!((bounds.max_lat, bounds.max_lon), (3.5, 4.5));
        let written = write_string(&data);
        assert!(written.contains("<bounds minlat='1.5' minlon='2.5' maxlat='3.5' maxlon='4.5' />"));
        assert_eq!(parse_str(&written).bounds, Some(bounds));
    }

    #[test]
    fn keeps_document_order() {
        let (_, order) = parse_str_ordered(SAMPLE);
        assert_eq!(
            order,
            vec![
                PrimitiveRef::Node(100),
                PrimitiveRef::Node(101),
                PrimitiveRef::Way(200),
                PrimitiveRef::Relation(300),
            ]
        );
    }

    #[test]
    fn reads_deleted_action() {
        let data =
            parse_str("<osm><node id='5' version='2' action='delete' lat='1' lon='2'/></osm>");
        assert!(data.node(5).unwrap().deleted);
    }

    #[test]
    fn malformed_xml_is_ignored_instead_of_panicking() {
        // Unterminated attributes and elements must stop the scanner, not slice out of
        // bounds. The parser is intentionally tolerant and yields whatever was complete.
        assert!(parse_str("").nodes.is_empty());
        assert!(parse_str("<osm><node id='1' lat='2' lon='3'").nodes.is_empty());
        assert!(parse_str("<osm><way id='7'><nd ref='1'").ways.is_empty());
        assert!(parse_str("<<<>>>").nodes.is_empty());
        assert!(parse_str("<osm><node id='1' lat='2' lon='3'/></osm>").node(1).is_some());
    }
}
