//! JOSM tagging-preset XML definitions.
//!
//! JOSM's presets are XML `<presets>` documents with nested `<group>` and
//! `<item>` elements, reusable `<chunk>` fragments pulled in with
//! `<reference>`, and form fields (`<combo>`, `<check>`, `<text>`, ...). This
//! module parses that schema into an owned catalog that can be searched,
//! matched against a primitive and applied to its tags. It is a reduced but
//! honest port of `TaggingPresetReader`: the elements the GUI form and the
//! matching need are supported, unknown elements are ignored like JOSM's
//! forward-compatible reader.
//!
//! The XML reader is a small self-contained scanner (the core has no XML
//! dependency); OSM XML has its own reader in [`crate::xml`].

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use crate::editor::Primitive;
use crate::model::{DataSet, Tags};
use crate::search::SearchQuery;

// ---------------------------------------------------------------------------
// A tiny XML tree
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default)]
struct XmlNode {
    name: String,
    attrs: Vec<(String, String)>,
    children: Vec<XmlNode>,
    text: String,
}

impl XmlNode {
    fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }

    fn children_named<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a XmlNode> {
        self.children.iter().filter(move |child| child.name == name)
    }
}

struct XmlParser<'a> {
    text: &'a str,
    bytes: &'a [u8],
    pos: usize,
    /// Element nesting depth, bounded by [`MAX_XML_DEPTH`].
    depth: usize,
}

/// How deeply elements may nest. The scanner builds a tree recursively, so a
/// hostile `<<<<...` document must be cut off before it overflows the stack.
const MAX_XML_DEPTH: usize = 128;

/// Most XML parts one preset item may expand through chunk references. A
/// cyclic or fan-out-heavy chunk graph would otherwise expand exponentially
/// even with the depth cap.
const MAX_PRESET_PARTS: usize = 10_000;

impl<'a> XmlParser<'a> {
    fn new(text: &'a str) -> Self {
        Self {
            text,
            bytes: text.as_bytes(),
            pos: 0,
            depth: 0,
        }
    }

    fn parse_document(&mut self) -> Option<XmlNode> {
        self.skip_misc();
        let node = self.parse_element()?;
        Some(node)
    }

    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }

    /// Skips whitespace, comments, processing instructions and doctypes.
    fn skip_misc(&mut self) {
        loop {
            self.skip_ws();
            let rest = &self.text[self.pos..];
            if rest.starts_with("<?") {
                match rest.find("?>") {
                    Some(end) => self.pos += end + 2,
                    None => self.pos = self.bytes.len(),
                }
            } else if rest.starts_with("<!--") {
                match rest.find("-->") {
                    Some(end) => self.pos += end + 3,
                    None => self.pos = self.bytes.len(),
                }
            } else if rest.starts_with("<!") {
                // A doctype may contain an internal subset in brackets.
                let mut depth = 0i64;
                let mut index = self.pos;
                while index < self.bytes.len() {
                    match self.bytes[index] {
                        b'[' => depth += 1,
                        // A malformed subset may close more than it opens; a
                        // saturating depth keeps the scan going instead of
                        // wrapping (or panicking with overflow checks).
                        b']' => depth = depth.saturating_sub(1),
                        b'>' if depth == 0 => {
                            index += 1;
                            break;
                        }
                        _ => {}
                    }
                    index += 1;
                }
                self.pos = index;
            } else {
                return;
            }
        }
    }

    fn parse_name(&mut self) -> Option<String> {
        let start = self.pos;
        while self.pos < self.bytes.len() {
            let byte = self.bytes[self.pos];
            if byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b':' | b'.') {
                self.pos += 1;
            } else {
                break;
            }
        }
        (self.pos > start).then(|| self.text[start..self.pos].to_owned())
    }

    fn parse_element(&mut self) -> Option<XmlNode> {
        if self.depth >= MAX_XML_DEPTH {
            return None;
        }
        self.depth += 1;
        let node = self.parse_element_inner();
        self.depth -= 1;
        node
    }

    fn parse_element_inner(&mut self) -> Option<XmlNode> {
        self.skip_misc();
        if self.bytes.get(self.pos) != Some(&b'<') {
            return None;
        }
        self.pos += 1;
        let name = self.parse_name()?;
        let mut node = XmlNode {
            name,
            ..XmlNode::default()
        };
        // Attributes.
        loop {
            self.skip_ws();
            match self.bytes.get(self.pos) {
                Some(b'/') => {
                    if self.bytes.get(self.pos + 1) != Some(&b'>') {
                        return None;
                    }
                    self.pos += 2;
                    return Some(node);
                }
                Some(b'>') => {
                    self.pos += 1;
                    break;
                }
                None => return None,
                _ => {
                    let key = self.parse_name()?;
                    self.skip_ws();
                    if self.bytes.get(self.pos) != Some(&b'=') {
                        return None;
                    }
                    self.pos += 1;
                    self.skip_ws();
                    let quote = *self.bytes.get(self.pos)?;
                    if quote != b'"' && quote != b'\'' {
                        return None;
                    }
                    self.pos += 1;
                    let start = self.pos;
                    while self.pos < self.bytes.len() && self.bytes[self.pos] != quote {
                        self.pos += 1;
                    }
                    let raw = &self.text[start..self.pos];
                    if self.pos < self.bytes.len() {
                        self.pos += 1;
                    }
                    node.attrs.push((key, unescape_xml(raw)));
                }
            }
        }
        // Content.
        let mut text = String::new();
        loop {
            if self.pos >= self.bytes.len() {
                break;
            }
            if self.bytes[self.pos] == b'<' {
                let rest = &self.text[self.pos..];
                if rest.starts_with("</") {
                    self.pos += 2;
                    let _ = self.parse_name();
                    self.skip_ws();
                    if self.bytes.get(self.pos) == Some(&b'>') {
                        self.pos += 1;
                    }
                    break;
                } else if rest.starts_with("<!--") {
                    match rest.find("-->") {
                        Some(end) => self.pos += end + 3,
                        None => self.pos = self.bytes.len(),
                    }
                    continue;
                } else if rest.starts_with("<![CDATA[") {
                    let start = self.pos + 9;
                    match self.text[start..].find("]]>") {
                        Some(end) => {
                            text.push_str(&self.text[start..start + end]);
                            self.pos = start + end + 3;
                        }
                        None => {
                            text.push_str(&self.text[start..]);
                            self.pos = self.bytes.len();
                        }
                    }
                    continue;
                } else if rest.starts_with("<?") {
                    match rest.find("?>") {
                        Some(end) => self.pos += end + 2,
                        None => self.pos = self.bytes.len(),
                    }
                    continue;
                }
                if let Some(child) = self.parse_element() {
                    node.children.push(child);
                } else {
                    break;
                }
            } else {
                let start = self.pos;
                while self.pos < self.bytes.len() && self.bytes[self.pos] != b'<' {
                    self.pos += 1;
                }
                text.push_str(&self.text[start..self.pos]);
            }
        }
        node.text = unescape_xml(text.trim());
        Some(node)
    }
}

/// Decodes the XML entities presets use (`&amp;`, `&lt;`, numeric refs...).
pub fn unescape_xml(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find('&') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let Some(end) = after.find(';') else {
            out.push_str(&rest[start..]);
            return out;
        };
        let entity = &after[..end];
        let decoded = match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ => entity
                .strip_prefix("#x")
                .or_else(|| entity.strip_prefix("#X"))
                .and_then(|hex| u32::from_str_radix(hex, 16).ok())
                .or_else(|| {
                    entity
                        .strip_prefix('#')
                        .and_then(|dec| dec.parse::<u32>().ok())
                })
                .and_then(char::from_u32),
        };
        match decoded {
            Some(c) => out.push(c),
            None => {
                out.push('&');
                out.push_str(entity);
                out.push(';');
            }
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

// ---------------------------------------------------------------------------
// The preset model
// ---------------------------------------------------------------------------

/// A primitive type a preset can apply to (`TaggingPresetType`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum PresetKind {
    #[default]
    Node,
    Way,
    ClosedWay,
    Relation,
    Multipolygon,
}

impl PresetKind {
    pub fn from_name(name: &str) -> Option<Self> {
        match name.trim() {
            "node" => Some(Self::Node),
            "way" => Some(Self::Way),
            "closedway" => Some(Self::ClosedWay),
            "relation" => Some(Self::Relation),
            "multipolygon" => Some(Self::Multipolygon),
            "area" => Some(Self::ClosedWay),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Node => "node",
            Self::Way => "way",
            Self::ClosedWay => "closedway",
            Self::Relation => "relation",
            Self::Multipolygon => "multipolygon",
        }
    }
}

/// How a field participates in matching (`KeyedItem.MatchType`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MatchMode {
    /// Never fails and never counts as a positive match.
    #[default]
    None,
    /// A positive match when the key is present.
    Key,
    /// The key must be present.
    KeyRequired,
    /// A positive match when the key is present with one of the values.
    KeyValue,
    /// The key must be present with one of the values.
    KeyValueRequired,
}

impl MatchMode {
    fn parse(text: &str, default: MatchMode) -> MatchMode {
        match text {
            "key" => Self::Key,
            "key!" => Self::KeyRequired,
            // JOSM's MatchType spells these without the underscore; the
            // underscore form is accepted for older custom files.
            "keyvalue" | "key_value" => Self::KeyValue,
            "keyvalue!" | "key_value!" => Self::KeyValueRequired,
            "none" => Self::None,
            _ => default,
        }
    }
}

/// How a field's last entered value is reused (`use_last_as_default`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UseLastAsDefault {
    /// Never reuse the last value (JOSM 0 / `"false"`).
    #[default]
    False,
    /// Reuse the last value for untagged primitives (JOSM 1 / `"true"`).
    True,
    /// Reuse the last value even for already tagged primitives (JOSM 2 /
    /// `"force"`).
    Force,
}

impl UseLastAsDefault {
    pub fn parse(text: &str) -> Self {
        match text {
            "force" => Self::Force,
            "true" => Self::True,
            _ => Self::False,
        }
    }

    pub fn is_use(self) -> bool {
        matches!(self, Self::True | Self::Force)
    }

    pub fn is_force(self) -> bool {
        matches!(self, Self::Force)
    }
}

/// One choice of a combo or multiselect (`PresetListEntry`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PresetListEntry {
    /// The value written to the tag; never translated.
    pub value: String,
    /// Text shown instead of `value`.
    pub display_value: String,
    /// A longer explanation shown below the display value.
    pub short_description: String,
    /// The icon shown with the entry.
    pub icon: Option<String>,
    /// The icon size in px; 0 means the icon's own size.
    pub icon_size: u16,
    /// `regions="…"`: the entry only applies inside these ISO3166 codes.
    pub regions: Vec<String>,
    /// `exclude_regions="true"`: `regions` lists where the entry is invalid.
    pub exclude_regions: bool,
    /// Whether the entry declared `regions` (JOSM checks `regions() != null`).
    pub regions_declared: bool,
    /// `<language>.display_value="…"` overrides, by language code.
    pub locale_display_values: LocaleStrings,
    /// `<language>.short_description="…"` overrides, by language code.
    pub locale_short_descriptions: LocaleStrings,
    /// Position in the document, before JOSM's display-value sort. The GUI
    /// restores it when the *Sort the Presets menu* preference is off.
    pub document_order: usize,
}

impl PresetListEntry {
    pub fn label(&self) -> &str {
        if self.display_value.is_empty() {
            &self.value
        } else {
            &self.display_value
        }
    }

    /// JOSM's `getDisplayValue`: a `values_no_i18n` field shows the raw value,
    /// otherwise the entry's language override, then the translated display
    /// value, then the translated value.
    pub fn localized_display_value(
        &self,
        context: Option<&str>,
        no_i18n: bool,
        tr: &dyn PresetTranslator,
    ) -> String {
        if no_i18n {
            return self.value.clone();
        }
        if let Some(text) = self.locale_display_values.get(tr.locale()) {
            return text.to_owned();
        }
        if !self.display_value.is_empty() {
            return tr.text(context, &self.display_value);
        }
        tr.text(context, &self.value)
    }

    /// JOSM's `getShortDescription`: the language override, else the plain
    /// translation of the short description (never the values context).
    pub fn localized_short_description(&self, tr: &dyn PresetTranslator) -> String {
        if let Some(text) = self.locale_short_descriptions.get(tr.locale()) {
            return text.to_owned();
        }
        tr.translate(&self.short_description)
    }
}

/// Per-language text overrides read from JOSM's `<language>.<attribute>`
/// attributes (the XML prefix is the language code plus a dot, e.g.
/// `de.name="Wohnstraße"`; `XmlObjectParser` maps it onto the `locale_*`
/// field of the element).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LocaleStrings {
    entries: BTreeMap<String, String>,
}

impl LocaleStrings {
    /// The override for one language code.
    pub fn get(&self, locale: Option<&str>) -> Option<&str> {
        locale
            .and_then(|code| self.entries.get(code))
            .map(String::as_str)
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Collects `<code>.<base>` attributes of one element.
    fn from_node(node: &XmlNode, base: &str) -> Self {
        let mut entries = BTreeMap::new();
        for (name, value) in &node.attrs {
            let Some((code, attribute)) = name.split_once('.') else {
                continue;
            };
            if attribute == base && !code.is_empty() && !value.is_empty() {
                entries.insert(code.to_owned(), value.clone());
            }
        }
        Self { entries }
    }

    fn insert(&mut self, code: &str, value: &str) {
        if !value.is_empty() {
            self.entries.insert(code.to_owned(), value.to_owned());
        }
    }
}

/// JOSM's `TaggingPresetItem.fixPresetString`: preset XML is read through
/// `MessageFormat`, which treats a single quote as a quoting character, so the
/// preset strings double their apostrophes before the translation lookup.
pub fn fix_preset_string(text: &str) -> String {
    text.replace('\'', "''")
}

/// The key JOSM's `trc` looks up: `":_" + context + "\n" + text`.
pub fn preset_context_key(context: &str, text: &str) -> String {
    format!("_:{context}\n{text}")
}

/// Translates preset text for one display language.
///
/// This mirrors JOSM's two lookups: `translate` is `tr(text)` and
/// `translate_context` is `trc(context, text)`. A contextual miss returns the
/// English text, never the plain key (JOSM does not fall back either).
pub trait PresetTranslator {
    /// The current language code, for `<language>.<attribute>` overrides.
    fn locale(&self) -> Option<&str> {
        None
    }

    /// JOSM's `tr(text)`.
    fn translate(&self, text: &str) -> String;

    /// JOSM's `trc(context, text)`.
    fn translate_context(&self, context: &str, text: &str) -> String;

    /// `trc` when a context is present, `tr` otherwise.
    fn text(&self, context: Option<&str>, text: &str) -> String {
        match context {
            Some(context) => self.translate_context(context, text),
            None => self.translate(text),
        }
    }
}

/// The identity translator: every string stays English.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoTranslation;

impl PresetTranslator for NoTranslation {
    fn translate(&self, text: &str) -> String {
        text.to_owned()
    }

    fn translate_context(&self, _context: &str, text: &str) -> String {
        text.to_owned()
    }
}

/// The value JOSM shows when a key has more than one value in the selection
/// (`KeyedItem.DIFFERENT`). It is never written to a tag.
pub const DIFFERENT_VALUE: &str = "<different>";

/// A parsed `value_template`/`name_template` expression (JOSM's template
/// engine): static text, `{key}` variables, `?{ 'search' 'text' | 'fallback' }`
/// conditions and `!{ 'search' 'text' }` context switches.
///
/// A context switch walks the parent/child primitives of the primitive being
/// rendered. [`Self::render`] over a bare tag map has no primitive context, so
/// a context switch renders nothing there (the Stage 2 behaviour);
/// [`Self::render_context`] evaluates it over a [`TemplatePrimitives`]
/// snapshot.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ValueTemplate {
    parts: Vec<TemplatePart>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum TemplatePart {
    Text(String),
    Variable(String),
    /// Alternatives of (search expression, text); an empty expression always
    /// matches and the last alternative is the fallback.
    Condition(Vec<(String, Vec<TemplatePart>)>),
    /// `!{ 'search expression' 'text' }`: render `text` for the first
    /// primitive the expression selects (JOSM's `ContextSwitchTemplate`).
    ContextSwitch {
        expression: ContextExpression,
        template: Vec<TemplatePart>,
    },
}

/// One primitive of a template context snapshot: the primitive's type, id,
/// tags and name, plus the indices of its parents (referring primitives) and
/// children (members) in the same snapshot.
#[derive(Clone, Debug, Default)]
pub struct TemplatePrimitive {
    pub id: i64,
    pub kind: PresetKind,
    pub tags: Tags,
    /// JOSM's `getLocalName`: the name in the user's language, else `name`.
    pub local_name: Option<String>,
    parents: Vec<usize>,
    children: Vec<usize>,
}

/// A bounded snapshot of a primitive and its parent/child primitives, the
/// data a context switch traverses. JOSM walks live `OsmPrimitive` objects;
/// ROSM walks this snapshot so the template engine stays independent of the
/// editor and its data set.
#[derive(Clone, Debug)]
pub struct TemplatePrimitives {
    primitives: Vec<TemplatePrimitive>,
    root: usize,
    /// Tag prefixes tried for `special:localname`, most specific first
    /// (JOSM's `LanguageInfo.getOSMLocaleCodes("name:")`). Empty means the
    /// plain `name` tag.
    name_prefixes: Vec<String>,
}

impl Default for TemplatePrimitives {
    fn default() -> Self {
        Self {
            primitives: vec![TemplatePrimitive::default()],
            root: 0,
            name_prefixes: Vec::new(),
        }
    }
}

impl TemplatePrimitives {
    /// A snapshot of just the root primitive, with no parents or children.
    pub fn single(data: &DataSet, root: Primitive) -> Self {
        let mut primitives = Vec::new();
        let mut indices = HashMap::new();
        let mut queue = std::collections::VecDeque::new();
        let Some(root) = ensure_template_primitive(
            data,
            root,
            &mut primitives,
            &mut indices,
            &mut queue,
            1,
        ) else {
            return Self::default();
        };
        Self {
            primitives,
            root,
            name_prefixes: Vec::new(),
        }
    }

    /// Builds the snapshot reachable from `root`, visiting at most `budget`
    /// primitives (the root always counts as one). Parents come before the
    /// child in referrer order (ways before relations); children keep the
    /// member order of their parent.
    pub fn from_dataset(data: &DataSet, root: Primitive, budget: usize) -> Self {
        let budget = budget.max(1);
        let mut primitives = Vec::new();
        let mut indices: HashMap<(u8, i64), usize> = HashMap::new();
        let mut queue = std::collections::VecDeque::new();
        let Some(root_index) = ensure_template_primitive(
            data,
            root,
            &mut primitives,
            &mut indices,
            &mut queue,
            budget,
        ) else {
            return Self::default();
        };
        while let Some(primitive) = queue.pop_front() {
            let index = indices[&primitive_key(primitive)];
            let mut parents = Vec::new();
            for parent in template_referrers(data, primitive) {
                if let Some(parent_index) = ensure_template_primitive(
                    data,
                    parent,
                    &mut primitives,
                    &mut indices,
                    &mut queue,
                    budget,
                ) {
                    parents.push(parent_index);
                }
            }
            let mut children = Vec::new();
            for child in template_members(data, primitive) {
                if let Some(child_index) = ensure_template_primitive(
                    data,
                    child,
                    &mut primitives,
                    &mut indices,
                    &mut queue,
                    budget,
                ) {
                    children.push(child_index);
                }
            }
            primitives[index].parents = parents;
            primitives[index].children = children;
        }
        Self {
            primitives,
            root: root_index,
            name_prefixes: Vec::new(),
        }
    }

    /// Sets the tag prefixes `special:localname` tries, most specific first
    /// (the language's `name:<code>` variants); `name` is always the last
    /// fallback.
    pub fn with_name_prefixes(mut self, prefixes: &[String]) -> Self {
        self.name_prefixes = prefixes
            .iter()
            .filter(|prefix| !prefix.is_empty())
            .cloned()
            .collect();
        self
    }

    /// The primitive the template is rendered for.
    pub fn root(&self) -> &TemplatePrimitive {
        &self.primitives[self.root]
    }

    /// A copy whose root primitive carries `tags` (the form's current values
    /// merged over the selected primitive), for value templates that react to
    /// edits.
    pub fn with_root_tags(&self, tags: &Tags) -> Self {
        let mut copy = self.clone();
        let root = copy.root;
        copy.primitives[root].tags = tags.clone();
        copy.primitives[root].local_name = tags.get("name").map(str::to_owned);
        copy
    }

    /// How many primitives the snapshot kept.
    pub fn len(&self) -> usize {
        self.primitives.len()
    }

    pub fn is_empty(&self) -> bool {
        self.primitives.is_empty()
    }
}

fn primitive_key(primitive: Primitive) -> (u8, i64) {
    match primitive {
        Primitive::Node(id) => (0, id),
        Primitive::Way(id) => (1, id),
        Primitive::Relation(id) => (2, id),
    }
}

fn ensure_template_primitive(
    data: &DataSet,
    primitive: Primitive,
    primitives: &mut Vec<TemplatePrimitive>,
    indices: &mut HashMap<(u8, i64), usize>,
    queue: &mut std::collections::VecDeque<Primitive>,
    budget: usize,
) -> Option<usize> {
    let key = primitive_key(primitive);
    if let Some(index) = indices.get(&key) {
        return Some(*index);
    }
    if primitives.len() >= budget {
        return None;
    }
    let (kind, id, tags) = match primitive {
        Primitive::Node(id) => {
            let node = data.node(id)?;
            (PresetKind::Node, id, node.tags.clone())
        }
        Primitive::Way(id) => {
            let way = data.way(id)?;
            let kind = if way.is_closed() {
                PresetKind::ClosedWay
            } else {
                PresetKind::Way
            };
            (kind, id, way.tags.clone())
        }
        Primitive::Relation(id) => {
            let relation = data.relation(id)?;
            let kind = if relation.tags.get("type") == Some("multipolygon") {
                PresetKind::Multipolygon
            } else {
                PresetKind::Relation
            };
            (kind, id, relation.tags.clone())
        }
    };
    let index = primitives.len();
    primitives.push(TemplatePrimitive {
        id,
        kind,
        local_name: tags.get("name").map(str::to_owned),
        tags,
        ..TemplatePrimitive::default()
    });
    indices.insert(key, index);
    queue.push_back(primitive);
    Some(index)
}

/// Primitives referring to `primitive`: ways containing a node, then relations
/// containing the node/way/relation (JOSM's `getReferrers(true)`).
fn template_referrers(data: &DataSet, primitive: Primitive) -> Vec<Primitive> {
    let mut referrers = Vec::new();
    if let Primitive::Node(id) = primitive {
        for way in data.ways.values() {
            if way.nodes.contains(&id) {
                referrers.push(Primitive::Way(way.id));
            }
        }
    }
    let (kind, id) = match primitive {
        Primitive::Node(id) => ("node", id),
        Primitive::Way(id) => ("way", id),
        Primitive::Relation(id) => ("relation", id),
    };
    for relation in data.relations.values() {
        if relation
            .members
            .iter()
            .any(|member| member.kind == kind && member.id == id)
        {
            referrers.push(Primitive::Relation(relation.id));
        }
    }
    referrers
}

/// The members of `primitive`: a way's nodes in order, a relation's members in
/// order.
fn template_members(data: &DataSet, primitive: Primitive) -> Vec<Primitive> {
    match primitive {
        Primitive::Node(_) => Vec::new(),
        Primitive::Way(id) => data
            .way(id)
            .map(|way| way.nodes.iter().map(|node| Primitive::Node(*node)).collect())
            .unwrap_or_default(),
        Primitive::Relation(id) => data
            .relation(id)
            .map(|relation| {
                relation
                    .members
                    .iter()
                    .filter_map(|member| match member.kind.as_str() {
                        "node" => Some(Primitive::Node(member.id)),
                        "way" => Some(Primitive::Way(member.id)),
                        "relation" => Some(Primitive::Relation(member.id)),
                        _ => None,
                    })
                    .collect()
            })
            .unwrap_or_default(),
    }
}

/// A `!{...}` search expression with JOSM's `parent()`/`child()` context
/// operators. Plain search terms are kept as compiled queries.
#[derive(Clone, Debug, PartialEq, Eq)]
enum ContextExpression {
    All,
    Query(SearchQuery),
    Parent(Box<ContextExpression>),
    Child(Box<ContextExpression>),
    And(Vec<ContextExpression>),
    Or(Vec<ContextExpression>),
    Not(Box<ContextExpression>),
}

/// What a template can read from: a bare tag map, or one primitive of a
/// snapshot (JOSM's `TemplateEngineDataProvider`).
trait TemplateProvider {
    fn template_keys(&self) -> Vec<String>;
    fn template_value(&self, key: &str, special: bool) -> Option<String>;
    fn evaluate(&self, expression: &str) -> bool;
    fn context(&self) -> Option<&TemplatePrimitives> {
        None
    }
}

struct TagsProvider<'a>(&'a Tags);

impl TemplateProvider for TagsProvider<'_> {
    fn template_keys(&self) -> Vec<String> {
        self.0.iter().map(|(key, _)| key.to_owned()).collect()
    }

    fn template_value(&self, key: &str, special: bool) -> Option<String> {
        if special {
            None
        } else {
            self.0.get(key).map(str::to_owned)
        }
    }

    fn evaluate(&self, expression: &str) -> bool {
        SearchQuery::parse(expression)
            .map(|query| query.matches_tags(self.0))
            .unwrap_or(false)
    }
}

struct PrimitiveProvider<'a> {
    context: &'a TemplatePrimitives,
    index: usize,
}

impl PrimitiveProvider<'_> {
    fn primitive(&self) -> &TemplatePrimitive {
        &self.context.primitives[self.index]
    }

    /// JOSM's `getLocalName`: the first language-specific `name:<code>` tag,
    /// else `name`.
    fn local_name(&self) -> Option<String> {
        let primitive = self.primitive();
        for prefix in &self.context.name_prefixes {
            if let Some(value) = primitive.tags.get(prefix) {
                return Some(value.to_owned());
            }
        }
        primitive.tags.get("name").map(str::to_owned)
    }
}

impl TemplateProvider for PrimitiveProvider<'_> {
    fn template_keys(&self) -> Vec<String> {
        let primitive = self.primitive();
        let mut keys = vec!["id".to_owned(), "localname".to_owned()];
        keys.extend(primitive.tags.iter().map(|(key, _)| key.to_owned()));
        keys
    }

    fn template_value(&self, key: &str, special: bool) -> Option<String> {
        let primitive = self.primitive();
        if special {
            if key.eq_ignore_ascii_case("id") {
                Some(primitive.id.to_string())
            } else if key.eq_ignore_ascii_case("localname") {
                self.local_name()
            } else {
                None
            }
        } else if let Some(value) = primitive.tags.get(key) {
            Some(value.to_owned())
        } else {
            // JOSM's Tagged.getIgnoreCase fallback.
            primitive
                .tags
                .iter()
                .find(|(candidate, _)| candidate.eq_ignore_ascii_case(key))
                .map(|(_, value)| value.to_owned())
        }
    }

    fn evaluate(&self, expression: &str) -> bool {
        let primitive = self.primitive();
        SearchQuery::parse(expression)
            .map(|query| query.matches_view(primitive.kind.name(), primitive.id, &primitive.tags))
            .unwrap_or(false)
    }

    fn context(&self) -> Option<&TemplatePrimitives> {
        Some(self.context)
    }
}

/// JOSM's `EMPTY_PROVIDER`, used for the second append of a context switch.
struct EmptyProvider;

impl TemplateProvider for EmptyProvider {
    fn template_keys(&self) -> Vec<String> {
        Vec::new()
    }

    fn template_value(&self, _key: &str, _special: bool) -> Option<String> {
        None
    }

    fn evaluate(&self, _expression: &str) -> bool {
        false
    }
}

impl ValueTemplate {
    /// Parses a template, returning a message for a malformed one.
    pub fn parse(pattern: &str) -> Result<Self, String> {
        let chars: Vec<char> = pattern.chars().collect();
        let mut pos = 0;
        let parts = parse_template_parts(&chars, &mut pos, None)?;
        if pos < chars.len() {
            return Err(format!("unexpected {:?} at {}", chars[pos], pos));
        }
        Ok(Self { parts })
    }

    /// Whether nothing in this template can be rendered (an empty pattern).
    pub fn is_empty(&self) -> bool {
        self.parts.is_empty()
    }

    /// Whether the template contains a `!{...}` context switch.
    pub fn has_context_switch(&self) -> bool {
        fn find(parts: &[TemplatePart]) -> bool {
            parts.iter().any(|part| match part {
                TemplatePart::ContextSwitch { .. } => true,
                TemplatePart::Condition(alternatives) => {
                    alternatives.iter().any(|(_, text)| find(text))
                }
                _ => false,
            })
        }
        find(&self.parts)
    }

    /// Renders the template against a tag map (JOSM's
    /// `TemplateEngineDataProvider` over one primitive's tags). A context
    /// switch has no primitive to walk here and renders nothing.
    pub fn render(&self, tags: &Tags) -> String {
        let mut out = String::new();
        render_template_parts(&self.parts, &TagsProvider(tags), &mut out);
        out
    }

    /// Renders the template for the root primitive of a snapshot, evaluating
    /// context switches over its parents/children like JOSM's
    /// `ContextSwitchTemplate`.
    pub fn render_context(&self, context: &TemplatePrimitives) -> String {
        let mut out = String::new();
        let provider = PrimitiveProvider { context, index: context.root };
        render_template_parts(&self.parts, &provider, &mut out);
        out
    }
}

fn render_template_parts(parts: &[TemplatePart], provider: &dyn TemplateProvider, out: &mut String) {
    for part in parts {
        match part {
            TemplatePart::Text(text) => out.push_str(text),
            TemplatePart::Variable(name) => append_variable(name, provider, out),
            TemplatePart::Condition(alternatives) => {
                let mut chosen = alternatives.len().saturating_sub(1);
                for (index, (expression, _)) in alternatives.iter().enumerate() {
                    let matches = if expression.trim().is_empty() {
                        true
                    } else {
                        provider.evaluate(expression)
                    };
                    if matches {
                        chosen = index;
                        break;
                    }
                }
                if let Some((_, text)) = alternatives.get(chosen) {
                    render_template_parts(text, provider, out);
                }
            }
            TemplatePart::ContextSwitch {
                expression,
                template,
            } => {
                // JOSM's ContextSwitchTemplate.appendText: when the provider
                // is a primitive, render the template for the first primitive
                // of the set, then render it once more with the empty
                // provider (which yields a condition's fallback); without a
                // primitive only the empty-provider pass runs.
                let Some(context) = provider.context() else {
                    render_template_parts(template, &EmptyProvider, out);
                    continue;
                };
                let primitives = context_primitives(expression, context);
                if let Some(first) = primitives.first() {
                    let sub = PrimitiveProvider {
                        context,
                        index: *first,
                    };
                    render_template_parts(template, &sub, out);
                }
                render_template_parts(template, &EmptyProvider, out);
            }
        }
    }
}

/// JOSM's `Variable.appendText`: `special:` names form a namespace, and
/// `special:special:key` addresses a real key called `special:key`.
fn append_variable(name: &str, provider: &dyn TemplateProvider, out: &mut String) {
    let lower = name.to_ascii_lowercase();
    let (variable, special) = match lower.strip_prefix("special:") {
        Some(_) => {
            let rest = &name["special:".len()..];
            if rest.to_ascii_lowercase().starts_with("special:") {
                (rest, false)
            } else {
                (rest, true)
            }
        }
        None => (name, false),
    };
    if special && variable == "everything" {
        let keys = provider.template_keys();
        for (index, key) in keys.iter().enumerate() {
            if index > 0 {
                out.push_str(", ");
            }
            out.push_str(key);
            out.push('=');
            if let Some(value) = provider.template_value(key, false) {
                out.push_str(&value);
            }
        }
    } else if let Some(value) = provider.template_value(variable, special) {
        out.push_str(&value);
    }
}

fn parse_template_parts(
    chars: &[char],
    pos: &mut usize,
    stop: Option<char>,
) -> Result<Vec<TemplatePart>, String> {
    let mut parts = Vec::new();
    let mut text = String::new();
    while *pos < chars.len() {
        let ch = chars[*pos];
        if Some(ch) == stop {
            break;
        }
        match ch {
            '\\' => {
                *pos += 1;
                match chars.get(*pos) {
                    Some('n') => text.push('\n'),
                    Some(other) => text.push(*other),
                    None => text.push('\\'),
                }
                *pos += 1;
            }
            '{' => {
                if !text.is_empty() {
                    parts.push(TemplatePart::Text(std::mem::take(&mut text)));
                }
                *pos += 1;
                let start = *pos;
                while *pos < chars.len() && chars[*pos] != '}' {
                    *pos += 1;
                }
                let name: String = chars[start..*pos].iter().collect();
                if *pos < chars.len() {
                    *pos += 1;
                }
                parts.push(TemplatePart::Variable(name.trim().to_owned()));
            }
            '?' if chars.get(*pos + 1) == Some(&'{') => {
                if !text.is_empty() {
                    parts.push(TemplatePart::Text(std::mem::take(&mut text)));
                }
                *pos += 2;
                parts.push(TemplatePart::Condition(parse_template_condition(
                    chars, pos,
                )?));
            }
            '!' if chars.get(*pos + 1) == Some(&'{') => {
                if !text.is_empty() {
                    parts.push(TemplatePart::Text(std::mem::take(&mut text)));
                }
                *pos += 2;
                let start = *pos;
                while *pos < chars.len() && chars[*pos] != '\'' {
                    if chars[*pos] == '\\' {
                        *pos += 1;
                    }
                    *pos += 1;
                }
                let expression: String = chars[start..*pos].iter().collect();
                if expression.trim().is_empty() {
                    return Err("context switch needs a search expression".to_owned());
                }
                if *pos < chars.len() {
                    *pos += 1;
                }
                let template = parse_template_parts(chars, pos, Some('\''))?;
                if chars.get(*pos) == Some(&'\'') {
                    *pos += 1;
                }
                while *pos < chars.len() && chars[*pos].is_whitespace() {
                    *pos += 1;
                }
                if chars.get(*pos) != Some(&'}') {
                    return Err(format!("expected }} after context switch at {pos}"));
                }
                *pos += 1;
                parts.push(TemplatePart::ContextSwitch {
                    expression: parse_context_expression(expression.trim())?,
                    template,
                });
            }
            _ => {
                text.push(ch);
                *pos += 1;
            }
        }
    }
    if !text.is_empty() {
        parts.push(TemplatePart::Text(text));
    }
    Ok(parts)
}

fn parse_template_condition(
    chars: &[char],
    pos: &mut usize,
) -> Result<Vec<(String, Vec<TemplatePart>)>, String> {
    let mut alternatives = Vec::new();
    loop {
        // JOSM's grammar: an optional unquoted search expression, then the
        // template text in single quotes. An empty expression always matches.
        let start = *pos;
        while *pos < chars.len() && chars[*pos] != '\'' {
            if chars[*pos] == '\\' {
                *pos += 1;
            }
            *pos += 1;
        }
        let expression: String = chars[start..*pos].iter().collect();
        if *pos < chars.len() {
            *pos += 1;
        }
        let text = parse_template_parts(chars, pos, Some('\''))?;
        if chars.get(*pos) == Some(&'\'') {
            *pos += 1;
        }
        alternatives.push((expression, text));
        while *pos < chars.len() && chars[*pos].is_whitespace() {
            *pos += 1;
        }
        match chars.get(*pos) {
            Some('|') => {
                *pos += 1;
            }
            Some('}') => {
                *pos += 1;
                return Ok(alternatives);
            }
            _ => return Err(format!("expected | or }} in condition at {pos}")),
        }
    }
}

// ---------------------------------------------------------------------------
// Context switch expressions (JOSM's ContextSwitchTemplate)
// ---------------------------------------------------------------------------

/// Parses the search expression of a `!{...}` switch and checks that it walks
/// to a different primitive, like JOSM's `ContextSwitchTemplate` constructor.
fn parse_context_expression(text: &str) -> Result<ContextExpression, String> {
    let tokens = tokenize_context_expression(text)?;
    let mut parser = ContextParser { tokens, pos: 0 };
    let expression = parser.parse_or()?;
    if parser.pos != parser.tokens.len() {
        return Err(format!(
            "unexpected {:?} in context switch",
            parser.tokens[parser.pos]
        ));
    }
    match transform_context_expression(expression.clone())? {
        Transformed::Set(_) => Ok(expression),
        Transformed::Condition(_) => Err(
            "context switch expression must return a different primitive than the current one"
                .to_owned(),
        ),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ContextToken {
    LParen,
    RParen,
    And,
    Or,
    Not,
    Word(String),
}

/// Splits a context switch expression into words and operators. Words keep
/// their `=`, `:`, `-` and quoted parts; whitespace only separates them.
fn tokenize_context_expression(text: &str) -> Result<Vec<ContextToken>, String> {
    let chars: Vec<char> = text.chars().collect();
    let mut tokens = Vec::new();
    let mut index = 0;
    while index < chars.len() {
        let ch = chars[index];
        match ch {
            c if c.is_whitespace() => index += 1,
            '(' => {
                tokens.push(ContextToken::LParen);
                index += 1;
            }
            ')' => {
                tokens.push(ContextToken::RParen);
                index += 1;
            }
            '&' => {
                tokens.push(ContextToken::And);
                index += 1;
            }
            '|' => {
                tokens.push(ContextToken::Or);
                index += 1;
            }
            '!' => {
                tokens.push(ContextToken::Not);
                index += 1;
            }
            '"' => {
                let start = index;
                index += 1;
                while index < chars.len() && chars[index] != '"' {
                    if chars[index] == '\\' {
                        index += 1;
                    }
                    index += 1;
                }
                if index < chars.len() {
                    index += 1;
                }
                tokens.push(ContextToken::Word(chars[start..index].iter().collect()));
            }
            _ => {
                let start = index;
                while index < chars.len()
                    && !chars[index].is_whitespace()
                    && !matches!(chars[index], '(' | ')' | '&' | '|' | '!')
                {
                    index += 1;
                }
                if start == index {
                    return Err(format!("unexpected {ch:?} in context switch"));
                }
                tokens.push(ContextToken::Word(chars[start..index].iter().collect()));
            }
        }
    }
    Ok(tokens)
}

struct ContextParser {
    tokens: Vec<ContextToken>,
    pos: usize,
}

impl ContextParser {
    fn peek(&self) -> Option<&ContextToken> {
        self.tokens.get(self.pos)
    }

    fn eat(&mut self, token: &ContextToken) -> bool {
        if self.peek() == Some(token) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn parse_or(&mut self) -> Result<ContextExpression, String> {
        let mut items = vec![self.parse_and()?];
        while self.eat(&ContextToken::Or) {
            items.push(self.parse_and()?);
        }
        Ok(if items.len() == 1 {
            items.pop().expect("one item")
        } else {
            ContextExpression::Or(items)
        })
    }

    fn parse_and(&mut self) -> Result<ContextExpression, String> {
        let mut items = vec![self.parse_unary()?];
        loop {
            let adjacent = matches!(
                self.peek(),
                Some(ContextToken::Word(_) | ContextToken::LParen | ContextToken::Not)
            );
            if self.eat(&ContextToken::And) || adjacent {
                items.push(self.parse_unary()?);
            } else {
                break;
            }
        }
        Ok(if items.len() == 1 {
            items.pop().expect("one item")
        } else {
            ContextExpression::And(items)
        })
    }

    fn parse_unary(&mut self) -> Result<ContextExpression, String> {
        if self.eat(&ContextToken::Not) {
            return Ok(ContextExpression::Not(Box::new(self.parse_unary()?)));
        }
        // A leading '-' negates the next operand, like JOSM's search parser.
        if let Some(ContextToken::Word(word)) = self.peek()
            && let Some(rest) = word.strip_prefix('-')
            && !rest.is_empty()
        {
            let rest = rest.to_owned();
            self.tokens[self.pos] = ContextToken::Word(rest);
            return Ok(ContextExpression::Not(Box::new(self.parse_unary()?)));
        }
        self.parse_primary()
    }

    fn parse_primary(&mut self) -> Result<ContextExpression, String> {
        match self.tokens.get(self.pos).cloned() {
            Some(ContextToken::LParen) => {
                self.pos += 1;
                let expression = self.parse_or()?;
                if !self.eat(&ContextToken::RParen) {
                    return Err("unclosed parenthesis in context switch".to_owned());
                }
                Ok(expression)
            }
            Some(ContextToken::Word(word)) if matches!(word.as_str(), "parent" | "child") => {
                self.pos += 1;
                self.parse_parent_or_child(&word)
            }
            Some(ContextToken::Word(_)) => {
                let mut words = Vec::new();
                while let Some(ContextToken::Word(word)) = self.peek() {
                    words.push(word.clone());
                    self.pos += 1;
                }
                let text = words.join(" ");
                SearchQuery::parse(&text)
                    .map(ContextExpression::Query)
                    .map_err(|error| format!("invalid context switch search {text:?}: {error}"))
            }
            other => Err(format!("unexpected {other:?} in context switch")),
        }
    }

    /// `parent(...)` / `child(...)`, or JOSM's unary form `parent <operand>`:
    /// the operand is one factor, so `parent type=a type=b` filters the child
    /// by `type=a` and the parent by `type=b`.
    fn parse_parent_or_child(&mut self, word: &str) -> Result<ContextExpression, String> {
        let operand = if self.eat(&ContextToken::LParen) {
            let inner = if self.tokens.get(self.pos) == Some(&ContextToken::RParen) {
                ContextExpression::All
            } else {
                self.parse_or()?
            };
            if !self.eat(&ContextToken::RParen) {
                return Err(format!("unclosed {word}(...) in context switch"));
            }
            inner
        } else if matches!(
            self.peek(),
            Some(ContextToken::Word(_) | ContextToken::LParen | ContextToken::Not)
        ) {
            self.parse_operand()?
        } else {
            ContextExpression::All
        };
        Ok(if word == "parent" {
            ContextExpression::Parent(Box::new(operand))
        } else {
            ContextExpression::Child(Box::new(operand))
        })
    }

    /// One unary factor of a `parent`/`child` operand.
    fn parse_operand(&mut self) -> Result<ContextExpression, String> {
        if self.eat(&ContextToken::Not) {
            return Ok(ContextExpression::Not(Box::new(self.parse_operand()?)));
        }
        match self.tokens.get(self.pos).cloned() {
            Some(ContextToken::LParen) => {
                self.pos += 1;
                let expression = self.parse_or()?;
                if !self.eat(&ContextToken::RParen) {
                    return Err("unclosed parenthesis in context switch".to_owned());
                }
                Ok(expression)
            }
            Some(ContextToken::Word(word)) if matches!(word.as_str(), "parent" | "child") => {
                self.pos += 1;
                self.parse_parent_or_child(&word)
            }
            Some(ContextToken::Word(word)) => {
                self.pos += 1;
                SearchQuery::parse(&word)
                    .map(ContextExpression::Query)
                    .map_err(|error| format!("invalid context switch search {word:?}: {error}"))
            }
            other => Err(format!("unexpected {other:?} in context switch")),
        }
    }
}

/// A context switch expression after JOSM's `ContextSwitchTemplate.transform`:
/// a walk over primitive sets, or a plain search condition.
#[derive(Clone, Debug)]
enum Transformed {
    Set(ContextSet),
    Condition(ContextExpression),
}

#[derive(Clone, Debug)]
struct ContextSet {
    kind: ContextSetKind,
    /// A search term conjoined with the set, applied to every result.
    condition: Option<ContextExpression>,
}

#[derive(Clone, Debug)]
enum ContextSetKind {
    Parent(Box<Transformed>),
    Child(Box<Transformed>),
    And(Box<ContextSet>, Box<ContextSet>),
    Or(Box<ContextSet>, Box<ContextSet>),
}

/// JOSM's `ContextSwitchTemplate.transform`: `parent()`/`child()` become set
/// expressions, `&` merges sets or attaches a condition, `|` needs sets on
/// both sides and `!` may not wrap a set.
fn transform_context_expression(
    expression: ContextExpression,
) -> Result<Transformed, String> {
    match expression {
        ContextExpression::Parent(inner) => Ok(Transformed::Set(ContextSet {
            kind: ContextSetKind::Parent(Box::new(transform_context_expression(*inner)?)),
            condition: None,
        })),
        ContextExpression::Child(inner) => Ok(Transformed::Set(ContextSet {
            kind: ContextSetKind::Child(Box::new(transform_context_expression(*inner)?)),
            condition: None,
        })),
        ContextExpression::And(items) => {
            let mut current: Option<Transformed> = None;
            for item in items {
                let transformed = transform_context_expression(item)?;
                current = Some(match (current, transformed) {
                    (None, transformed) => transformed,
                    (Some(Transformed::Set(mut set)), Transformed::Condition(condition)) => {
                        set.condition = Some(match set.condition.take() {
                            Some(existing) => ContextExpression::And(vec![existing, condition]),
                            None => condition,
                        });
                        Transformed::Set(set)
                    }
                    (Some(Transformed::Condition(condition)), Transformed::Set(mut set)) => {
                        set.condition = Some(match set.condition.take() {
                            Some(existing) => ContextExpression::And(vec![condition, existing]),
                            None => condition,
                        });
                        Transformed::Set(set)
                    }
                    (Some(Transformed::Set(left)), Transformed::Set(right)) => {
                        Transformed::Set(ContextSet {
                            kind: ContextSetKind::And(Box::new(left), Box::new(right)),
                            condition: None,
                        })
                    }
                    (Some(Transformed::Condition(left)), Transformed::Condition(right)) => {
                        Transformed::Condition(ContextExpression::And(vec![left, right]))
                    }
                });
            }
            Ok(current.unwrap_or(Transformed::Condition(ContextExpression::All)))
        }
        ContextExpression::Or(items) => {
            let mut sets = Vec::new();
            let mut conditions = Vec::new();
            for item in items {
                match transform_context_expression(item)? {
                    Transformed::Set(set) => sets.push(set),
                    Transformed::Condition(condition) => conditions.push(condition),
                }
            }
            if !sets.is_empty() && !conditions.is_empty() {
                return Err(
                    "each side of | in a context switch must return a set of primitives".to_owned(),
                );
            }
            if sets.is_empty() {
                Ok(Transformed::Condition(ContextExpression::Or(conditions)))
            } else {
                let mut sets = sets.into_iter();
                let mut current = sets.next().expect("one set");
                for set in sets {
                    current = ContextSet {
                        kind: ContextSetKind::Or(Box::new(current), Box::new(set)),
                        condition: None,
                    };
                }
                Ok(Transformed::Set(current))
            }
        }
        ContextExpression::Not(inner) => match transform_context_expression(*inner)? {
            Transformed::Set(_) => Err(
                "! cannot be used around a parent()/child() set in a context switch".to_owned(),
            ),
            Transformed::Condition(condition) => {
                Ok(Transformed::Condition(ContextExpression::Not(Box::new(
                    condition,
                ))))
            }
        },
        other => Ok(Transformed::Condition(other)),
    }
}

/// Evaluates a parsed context switch against the snapshot, returning the
/// primitives of the set in JOSM's order.
fn context_primitives(expression: &ContextExpression, context: &TemplatePrimitives) -> Vec<usize> {
    match transform_context_expression(expression.clone()) {
        Ok(Transformed::Set(set)) => context_set_primitives(&set, context, context.root),
        _ => Vec::new(),
    }
}

fn context_set_primitives(
    set: &ContextSet,
    context: &TemplatePrimitives,
    root: usize,
) -> Vec<usize> {
    let matches_condition = |primitive: usize| match &set.condition {
        None => true,
        Some(condition) => context_expression_matches(condition, context, primitive),
    };
    match &set.kind {
        ContextSetKind::Parent(child) => {
            let children = transformed_primitives(child, context, root);
            let mut result = Vec::new();
            for child in children {
                for parent in &context.primitives[child].parents {
                    if matches_condition(*parent) {
                        result.push(*parent);
                    }
                }
            }
            result
        }
        ContextSetKind::Child(parent) => {
            let parents = transformed_primitives(parent, context, root);
            let mut result = Vec::new();
            for parent in parents {
                // JOSM's ChildSet adds every node of a way regardless of the
                // condition (the condition only controls a duplicate add), so
                // the condition is only applied to relation members here.
                if matches!(context.primitives[parent].kind, PresetKind::Way | PresetKind::ClosedWay)
                {
                    result.extend(context.primitives[parent].children.iter().copied());
                    continue;
                }
                for child in &context.primitives[parent].children {
                    if matches_condition(*child) {
                        result.push(*child);
                    }
                }
            }
            result
        }
        ContextSetKind::And(left, right) => {
            let left = context_set_primitives(left, context, root);
            context_set_primitives(right, context, root)
                .into_iter()
                .filter(|primitive| left.contains(primitive))
                .filter(|primitive| matches_condition(*primitive))
                .collect()
        }
        ContextSetKind::Or(left, right) => {
            let mut result = context_set_primitives(left, context, root);
            for primitive in context_set_primitives(right, context, root) {
                if !result.contains(&primitive) {
                    result.push(primitive);
                }
            }
            result.retain(|primitive| matches_condition(*primitive));
            result
        }
    }
}

fn transformed_primitives(
    transformed: &Transformed,
    context: &TemplatePrimitives,
    root: usize,
) -> Vec<usize> {
    match transformed {
        Transformed::Set(set) => context_set_primitives(set, context, root),
        Transformed::Condition(condition) => {
            if context_expression_matches(condition, context, root) {
                vec![root]
            } else {
                Vec::new()
            }
        }
    }
}

/// A plain search condition against one primitive of the snapshot.
fn context_expression_matches(
    expression: &ContextExpression,
    context: &TemplatePrimitives,
    index: usize,
) -> bool {
    let primitive = &context.primitives[index];
    match expression {
        ContextExpression::All => true,
        ContextExpression::Query(query) => {
            query.matches_view(primitive.kind.name(), primitive.id, &primitive.tags)
        }
        ContextExpression::And(items) => items
            .iter()
            .all(|item| context_expression_matches(item, context, index)),
        ContextExpression::Or(items) => items
            .iter()
            .any(|item| context_expression_matches(item, context, index)),
        ContextExpression::Not(inner) => !context_expression_matches(inner, context, index),
        ContextExpression::Parent(_) | ContextExpression::Child(_) => false,
    }
}

/// Usage information about one key over a whole selection (JOSM's
/// `KeyedItem.Usage`): every distinct value with its count, whether a primitive
/// lacked the key, and whether any primitive had tags at all.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PresetUsage {
    pub values: BTreeMap<String, usize>,
    pub had_keys: bool,
    pub had_empty: bool,
    pub selected_count: usize,
}

impl PresetUsage {
    /// JOSM's `determineTextUsage`.
    pub fn determine(tag_maps: &[&Tags], key: &str) -> Self {
        let mut usage = Self {
            selected_count: tag_maps.len(),
            ..Self::default()
        };
        for tags in tag_maps {
            match tags.get(key) {
                Some(value) => *usage.values.entry(value.to_owned()).or_insert(0) += 1,
                None => usage.had_empty = true,
            }
            if !tags.is_empty() {
                usage.had_keys = true;
            }
        }
        usage
    }

    /// JOSM's `determineBooleanUsage`: values are normalized with
    /// `OsmUtils.getNamedOsmBoolean` (`true`/`1`/`on` become `yes`).
    pub fn determine_boolean(tag_maps: &[&Tags], key: &str) -> Self {
        let mut usage = Self {
            selected_count: tag_maps.len(),
            ..Self::default()
        };
        for tags in tag_maps {
            if let Some(value) = tags.get(key) {
                let named = osm_utils_rs::port::get_named_osm_boolean(value.to_owned())
                    .unwrap_or_else(|_| value.to_owned());
                *usage.values.entry(named).or_insert(0) += 1;
            }
            if !tags.is_empty() {
                usage.had_keys = true;
            }
        }
        usage
    }

    /// Exactly one value and no primitive without the key.
    pub fn has_unique_value(&self) -> bool {
        self.values.len() == 1 && !self.had_empty
    }

    /// No primitive has the key.
    pub fn unused(&self) -> bool {
        self.values.is_empty()
    }

    /// The first value in sorted order (JOSM's `getFirst`).
    pub fn first(&self) -> Option<&str> {
        self.values.keys().next().map(String::as_str)
    }

    /// Splits every value on `delimiter`, keeping the counts (JOSM's
    /// `Usage.splitValues`, used by multiselect).
    pub fn split_values(&self, delimiter: &str) -> Self {
        let mut usage = Self {
            had_keys: self.had_keys,
            had_empty: self.had_empty,
            selected_count: self.selected_count,
            ..Self::default()
        };
        for (value, count) in &self.values {
            if delimiter.is_empty() {
                *usage.values.entry(value.clone()).or_insert(0) += count;
                continue;
            }
            for part in value.split(delimiter) {
                *usage.values.entry(part.to_owned()).or_insert(0) += count;
            }
        }
        usage
    }
}

/// The initial state of one form field over the whole selection (JOSM's
/// `KeyedItem` initial value plus the value it must be compared with when the
/// form is applied).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PresetFieldValue {
    /// What the widget shows; [`DIFFERENT_VALUE`] for mixed values.
    pub value: String,
    /// The value an untouched field keeps; `None` means "always apply" (a
    /// default was filled in, like JOSM's `originalValue == null`).
    pub original: Option<String>,
    /// The per-primitive usage the widget offers choices from.
    pub usage: PresetUsage,
}

impl PresetFieldValue {
    /// Whether applying the form should write this field: unchanged fields are
    /// left out, exactly like JOSM's `addCommands` (an untouched empty field
    /// with no original is left out too).
    pub fn changed(&self) -> bool {
        match &self.original {
            Some(original) => original != &self.value,
            None => !self.value.is_empty(),
        }
    }
}

/// The form widget of one preset field.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum FieldKind {
    /// A choice field; `editable` allows a free value. `display_values` is
    /// the human-readable label of each entry of `values`, when JOSM has one.
    Combo {
        values: Vec<String>,
        display_values: Vec<String>,
        editable: bool,
        default: Option<String>,
    },
    /// A checkbox writing `value_on` / `value_off`.
    Check {
        value_on: String,
        value_off: String,
        default: Option<bool>,
        disable_off: bool,
    },
    /// A free text field.
    Text { default: Option<String> },
    /// Several values joined by `delimiter`.
    MultiSelect {
        values: Vec<String>,
        display_values: Vec<String>,
        delimiter: String,
        default: Option<String>,
    },
    /// A JOSM `<checkgroup columns="N">`: checks laid out in a grid and
    /// matched as "any check matches".
    CheckGroup {
        columns: usize,
        checks: Vec<PresetField>,
    },
    /// A layout element: `<space/>` or `<separator/>`, no tag of its own.
    #[default]
    Space,
    /// A layout element: `<label text="..."/>`, no tag of its own.
    Label { text: String },
    /// A JOSM `<optional>` heading; the fields after it stay ordinary
    /// fields (JOSM only inserts a label, it does not disable anything).
    Optional { text: String },
}

/// One editable field of a preset.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PresetField {
    pub key: String,
    pub label: String,
    pub kind: FieldKind,
    pub match_mode: MatchMode,
    /// `regions="…"`: the field is only valid inside these ISO3166 codes.
    pub regions: Vec<String>,
    /// `exclude_regions="true"`: `regions` lists where the field is invalid.
    pub exclude_regions: bool,
    /// Whether the field declared `regions` (JOSM checks `regions() != null`).
    pub regions_declared: bool,
    /// The combo/multiselect choices with their display text, description,
    /// icon and per-entry regions.
    pub list_entries: Vec<PresetListEntry>,
    /// `text_context="…"`: translation context of the label, for later
    /// localization.
    pub text_context: Option<String>,
    /// `<language>.text="…"` overrides of the label, by language code.
    pub locale_texts: LocaleStrings,
    /// `icon="…"`: the icon shown with the label or entry.
    pub icon: Option<String>,
    /// `icon_size="…"`: the icon size in px (JOSM default 16 for text items).
    pub icon_size: u16,
    /// `multiline="true"`: a multiline text editor.
    pub multiline: bool,
    /// `length`: maximum number of characters (text/combo) or a widget width.
    pub length: usize,
    /// `delete_if_empty="true"`: an empty value removes the tag.
    pub delete_if_empty: bool,
    /// `use_last_as_default`: remember and prefill the last entered value.
    pub use_last_as_default: UseLastAsDefault,
    /// `auto_increment="-2,-1,+1,+2"`: the increment buttons of a text field.
    pub auto_increment: Vec<i32>,
    /// `alternative_autocomplete_keys="name,…"`: extra keys whose values are
    /// suggested in this field.
    pub alternative_autocomplete_keys: Vec<String>,
    /// `values_from="java.util.Locale#getISOCountries"`: where the choices
    /// come from instead of `values`.
    pub values_from: Option<String>,
    /// `values_sort` (JOSM default true): sort the choices by display text.
    pub values_sort: bool,
    /// `values_searchable`: include the choices in preset search.
    pub values_searchable: bool,
    /// `values_context="…"`: translation context of the choices, for later
    /// localization.
    pub values_context: Option<String>,
    /// `values_no_i18n="true"`: never translate the choices.
    pub values_no_i18n: bool,
    /// `rows`: visible rows of a multiselect list.
    pub rows: usize,
    /// `normalize` (JOSM default true): trim and collapse the whitespace of a
    /// text value when it is applied.
    pub normalize: bool,
    /// `value_template="..."`: a computed text value (JOSM's template
    /// engine). Only rendered for a single selected primitive, like JOSM.
    pub value_template: Option<ValueTemplate>,
}

impl PresetField {
    /// The values the field offers, like JOSM `KeyedItem.getValues()`.
    pub fn values(&self) -> Vec<String> {
        match &self.kind {
            FieldKind::Combo { values, .. } | FieldKind::MultiSelect { values, .. } => {
                values.clone()
            }
            FieldKind::Check {
                value_on,
                value_off,
                disable_off,
                ..
            } => {
                if *disable_off {
                    vec![value_on.clone()]
                } else {
                    vec![value_on.clone(), value_off.clone()]
                }
            }
            FieldKind::Text { default } => default.iter().cloned().collect(),
            FieldKind::CheckGroup { .. }
            | FieldKind::Space
            | FieldKind::Label { .. }
            | FieldKind::Optional { .. } => Vec::new(),
        }
    }

    /// The label shown for `value` in a combo or multiselect.
    pub fn display_value(&self, value: &str) -> String {
        self.display_value_with(value, &NoTranslation)
    }

    /// [`Self::display_value`] with a localization: JOSM's
    /// `PresetListEntry.getDisplayValue` (a `values_no_i18n` field never
    /// translates), including the `values_context` lookup.
    pub fn display_value_with(&self, value: &str, tr: &dyn PresetTranslator) -> String {
        // JOSM never translates a values_no_i18n field: the tag value is shown.
        if self.values_no_i18n {
            return value.to_owned();
        }
        if let Some(entry) = self.list_entries.iter().find(|entry| entry.value == value) {
            return entry.localized_display_value(self.values_context.as_deref(), false, tr);
        }
        match &self.kind {
            FieldKind::Combo {
                values,
                display_values,
                ..
            }
            | FieldKind::MultiSelect {
                values,
                display_values,
                ..
            } => values
                .iter()
                .position(|candidate| candidate == value)
                .and_then(|index| display_values.get(index))
                .filter(|label| !label.is_empty())
                .map(|label| tr.text(self.values_context.as_deref(), label))
                .unwrap_or_else(|| value.to_owned()),
            _ => value.to_owned(),
        }
    }

    /// The localized label shown above a field (JOSM's `locale_text`).
    pub fn localized_label(&self, tr: &dyn PresetTranslator) -> String {
        if let Some(text) = self.locale_texts.get(tr.locale()) {
            return text.to_owned();
        }
        tr.text(
            self.text_context.as_deref(),
            &fix_preset_string(&self.label),
        )
    }

    /// The entries in JOSM's display order: by localized display text when
    /// `values_sort` and the *Sort the Presets menu* preference are on,
    /// otherwise the document order.
    pub fn entries_for_display(
        &self,
        tr: &dyn PresetTranslator,
        sort_menu: bool,
    ) -> Vec<PresetListEntry> {
        let mut entries = self.list_entries.clone();
        if self.values_sort && sort_menu {
            let context = self.values_context.as_deref();
            let no_i18n = self.values_no_i18n;
            entries.sort_by(|left, right| {
                alphanum_cmp(
                    &left.localized_display_value(context, no_i18n, tr),
                    &right.localized_display_value(context, no_i18n, tr),
                )
            });
        } else {
            entries.sort_by_key(|entry| entry.document_order);
        }
        entries
    }

    /// The list entry for `value`, with its description, icon and regions.
    pub fn list_entry(&self, value: &str) -> Option<&PresetListEntry> {
        self.list_entries.iter().find(|entry| entry.value == value)
    }

    /// The short description of `value`, when the entry has one.
    pub fn short_description(&self, value: &str) -> String {
        self.list_entry(value)
            .map(|entry| entry.short_description.clone())
            .unwrap_or_default()
    }

    /// [`Self::short_description`] in the display language.
    pub fn short_description_with(&self, value: &str, tr: &dyn PresetTranslator) -> String {
        self.list_entry(value)
            .map(|entry| entry.localized_short_description(tr))
            .unwrap_or_default()
    }

    /// Whether the field writes a tag.
    pub fn is_keyed(&self) -> bool {
        !self.key.is_empty()
    }

    /// The value written for a text field, normalized like JOSM's
    /// `Text.addCommands`: trimmed, with whitespace runs collapsed to one
    /// space (newlines are kept in a multiline field).
    pub fn normalize_value(&self, value: &str) -> String {
        if !self.normalize || !matches!(self.kind, FieldKind::Text { .. }) {
            return value.to_owned();
        }
        let trimmed = value.trim();
        if trimmed.is_empty() {
            return String::new();
        }
        let mut result = String::with_capacity(trimmed.len());
        let mut in_space = false;
        for ch in trimmed.chars() {
            if ch == '\n' && self.multiline {
                result.push(ch);
                in_space = false;
            } else if ch.is_whitespace() {
                if !in_space {
                    result.push(' ');
                    in_space = true;
                }
            } else {
                result.push(ch);
                in_space = false;
            }
        }
        result
    }

    /// Whether applying the form should write this field. A check differs
    /// from the other widgets: JOSM applies it whenever an effective default
    /// was shown (`def != null`), even in the unset state (which removes the
    /// key).
    pub fn value_changed(&self, value: &PresetFieldValue) -> bool {
        match self.kind {
            FieldKind::Check { .. } => match &value.original {
                Some(original) => original != &value.value,
                None => true,
            },
            _ => value.changed(),
        }
    }

    /// Every keyed field, descending into a check group.
    pub fn keyed_fields<'a>(&'a self, out: &mut Vec<&'a PresetField>) {
        match &self.kind {
            FieldKind::CheckGroup { checks, .. } => {
                for check in checks {
                    check.keyed_fields(out);
                }
            }
            _ if self.is_keyed() => out.push(self),
            _ => {}
        }
    }
}

/// One `<key>` element that declares regions: JOSM's `Key` is a
/// `RegionSpecific` `KeyedItem`, so the TagChecker validates it too.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PresetKeyRegion {
    pub key: String,
    /// The fixed value, when the key element writes one.
    pub value: Option<String>,
    pub regions: Vec<String>,
    pub exclude_regions: bool,
    pub regions_declared: bool,
}

/// One tagging preset (`<item>`).
#[derive(Clone, Debug, Default)]
pub struct PresetItem {
    pub name: String,
    /// Full group path, e.g. `Highway / Streets`.
    pub group: String,
    /// Accepted primitive types; empty means every type.
    pub types: Vec<PresetKind>,
    pub icon: Option<String>,
    /// `<key key=... value=...>` tags applied by the preset.
    pub fixed_tags: Vec<(String, String)>,
    /// Fields shown in the form (combos, checks, texts, ...).
    pub fields: Vec<PresetField>,
    /// Conditions every primitive must satisfy, in document order.
    pub conditions: Vec<PresetCondition>,
    /// Expected relation member roles (`<roles><role .../></roles>`).
    pub roles: Vec<PresetRole>,
    /// `regions="…"`: the preset is only valid inside these ISO3166 codes.
    pub regions: Vec<String>,
    /// `exclude_regions="true"`: `regions` lists where the preset is invalid.
    pub exclude_regions: bool,
    /// Whether the item itself declared `regions` (JOSM inherits a group's
    /// regions only when the item's own `regions` is null).
    pub regions_declared: bool,
    /// `<key>` elements that declare regions, for the region validation.
    pub key_regions: Vec<PresetKeyRegion>,
    /// `<link wiki="..."/>` help links shown with the preset.
    pub links: Vec<String>,
    /// `<preset_link preset_name="..."/>` jumps to another preset.
    pub preset_links: Vec<PresetLink>,
    /// `match_expression="..."`: the JOSM search expression as written.
    pub match_expression: Option<String>,
    /// The compiled `match_expression`, evaluated against the primitive's
    /// tags together with the `<key>` conditions. `None` when the item has no
    /// expression (or the expression failed to parse).
    pub match_query: Option<SearchQuery>,
    /// `override="true"`: on an id clash this item replaces the existing one
    /// instead of being renamed (see [`PresetCatalog::add_path`]).
    pub overrides: bool,
    /// `name_context="…"`: translation context of the name, for later
    /// localization.
    pub name_context: Option<String>,
    /// `<language>.name="…"` overrides of the name, by language code.
    pub locale_names: LocaleStrings,
    /// Display metadata of every entry of `links`, in the same order.
    pub link_info: Vec<PresetLinkInfo>,
    /// `name_template="…"`: the template JOSM's name formatter uses for this
    /// preset's primitives instead of the default name.
    pub name_template: Option<ValueTemplate>,
    /// `name_template_filter="…"`: a search expression selecting which
    /// primitives the name template applies to (default: the preset matches).
    pub name_template_filter: Option<SearchQuery>,
    /// `preset_name_label` (JOSM default false): show the preset name and
    /// icon as a heading in the form. 913 of the 914 catalogue items set it.
    pub preset_name_label: bool,
}

/// One `<preset_link>`: a jump to another preset, with its display text.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PresetLink {
    pub preset_name: String,
    pub text: String,
    /// `text_context="…"`: translation context, for later localization.
    pub text_context: Option<String>,
    /// `<language>.text="…"` overrides of the link text, by language code.
    pub locale_texts: LocaleStrings,
}

impl PresetLink {
    /// The link text in the display language.
    pub fn localized_text(&self, tr: &dyn PresetTranslator) -> String {
        if let Some(text) = self.locale_texts.get(tr.locale()) {
            return text.to_owned();
        }
        tr.text(
            self.text_context.as_deref(),
            &fix_preset_string(&self.text),
        )
    }
}

/// The display metadata of one `<link>` help entry.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PresetLinkInfo {
    /// `text="…"`: the label; empty means the UI's own "More information".
    pub text: String,
    /// `text_context="…"`: translation context of the label.
    pub text_context: Option<String>,
    /// `<language>.text="…"` overrides of the label, by language code.
    pub locale_texts: LocaleStrings,
    /// `<language>.href="…"` overrides of the URL, by language code.
    pub locale_hrefs: LocaleStrings,
}

/// One expected relation member role of a preset (`<role>`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PresetRole {
    /// The role value written into the relation.
    pub key: String,
    /// The human-readable label; falls back to `key`.
    pub text: String,
    /// `text_context="…"`: translation context of `text`.
    pub text_context: Option<String>,
    /// `<language>.text="…"` overrides of the label, by language code.
    pub locale_texts: LocaleStrings,
    /// Accepted primitive types for members with this role.
    pub types: Vec<PresetKind>,
    /// Whether `key` is a regular expression (JOSM's `regexp` attribute).
    pub regexp: bool,
    /// At least one member must carry the role (`requisite="required"`).
    pub required: bool,
    /// An exact member count (`count` attribute), when given.
    pub count: Option<u16>,
    /// A search expression the member must match.
    pub member_expression: Option<String>,
    /// The compiled `member_expression`, evaluated against a member's type,
    /// id and tags by [`Self::matches_member`].
    pub member_query: Option<SearchQuery>,
}

impl PresetRole {
    /// The label shown in the relation editor: the text, with the role value
    /// in parentheses when they differ.
    pub fn label(&self) -> String {
        if self.text.is_empty() || self.text == self.key {
            self.key.clone()
        } else {
            format!("{} ({})", self.text, self.key)
        }
    }

    /// [`Self::label`] with the text translated (JOSM's `locale_text`).
    pub fn localized_label(&self, tr: &dyn PresetTranslator) -> String {
        let text = match self.locale_texts.get(tr.locale()) {
            Some(text) => text.to_owned(),
            None => tr.text(
                self.text_context.as_deref(),
                &fix_preset_string(&self.text),
            ),
        };
        if text.is_empty() || text == self.key {
            self.key.clone()
        } else {
            format!("{} ({})", text, self.key)
        }
    }

    /// Whether a relation member matches `member_expression` (JOSM's
    /// `Role#memberExpression.match(OsmPrimitive)`).
    pub fn matches_member(&self, kind: PresetKind, id: i64, tags: &Tags) -> bool {
        self.member_query
            .as_ref()
            .is_some_and(|query| query.matches_view(kind.name(), id, tags))
    }

    /// Whether `role` names this entry (exact, or by the `regexp` key).
    ///
    /// The `<role regexp="true" key="...">` case supports JOSM's common
    /// patterns (literals, `.`, `.*`, `^` and `$`); a richer expression than
    /// that is matched only when it is equal to the role.
    pub fn is_role(&self, role: &str) -> bool {
        if self.regexp {
            simple_regex_matches(&self.key, role)
        } else {
            self.key == role
        }
    }
}

/// One matching condition of a preset, mirroring `TaggingPresetItem.matches`.
#[derive(Clone, Debug)]
pub enum PresetCondition {
    /// A `<key>`: present, optionally with one exact value.
    Key {
        key: String,
        value: Option<String>,
        mode: MatchMode,
    },
    /// A keyed form field (combo, check, text, ...).
    Field {
        key: String,
        values: Vec<String>,
        mode: MatchMode,
    },
    /// A `<checkgroup>`: positive when any inner check matches, neutral
    /// otherwise. JOSM's `CheckGroup.matches` ignores inner negative results.
    AnyOf(Vec<PresetCondition>),
}

impl PresetCondition {
    /// `None` is neutral, `Some(true)` a positive match, `Some(false)` a veto.
    fn evaluate(&self, tags: &Tags) -> Option<bool> {
        if let Self::AnyOf(items) = self {
            return items
                .iter()
                .any(|item| item.evaluate(tags) == Some(true))
                .then_some(true);
        }
        let (key, values, mode): (&str, &[String], MatchMode) = match self {
            Self::Key { key, value, mode } => (
                key,
                value.as_ref().map(std::slice::from_ref).unwrap_or_default(),
                *mode,
            ),
            Self::Field {
                key,
                values,
                mode,
            } => (key, values, *mode),
            Self::AnyOf(_) => unreachable!("handled above"),
        };
        if mode == MatchMode::None {
            return None;
        }
        let present = tags.get(key);
        match mode {
            MatchMode::None => None,
            MatchMode::Key => present.map(|_| true),
            MatchMode::KeyRequired => Some(present.is_some()),
            MatchMode::KeyValue => present
                .filter(|value| values.is_empty() || values.iter().any(|v| v == value))
                .map(|_| true),
            MatchMode::KeyValueRequired => Some(
                present.is_some_and(|value| values.is_empty() || values.iter().any(|v| v == value)),
            ),
        }
    }
}

/// One selected primitive as the preset applicability rule sees it: its type,
/// id and tags (JOSM's `OsmPrimitive`).
#[derive(Clone, Copy, Debug)]
pub struct PresetSelection<'a> {
    pub kind: PresetKind,
    pub id: i64,
    pub tags: &'a Tags,
}

impl PresetItem {
    /// JOSM's preset applicability for the "Show only applicable to selection"
    /// filter: the preset types must cover every selected type, or - for a
    /// relation preset with roles - a selected member must match one of the
    /// role member expressions, so a new relation can still be created.
    pub fn applies_to_selection(&self, selection: &[PresetSelection<'_>]) -> bool {
        if self.types.is_empty()
            || selection
                .iter()
                .all(|primitive| self.types.contains(&primitive.kind))
        {
            return true;
        }
        if self.types.contains(&PresetKind::Relation) && !self.roles.is_empty() {
            return selection.iter().any(|primitive| {
                self.roles
                    .iter()
                    .any(|role| role.matches_member(primitive.kind, primitive.id, primitive.tags))
            });
        }
        false
    }
}

impl PresetItem {
    /// `Name (Group)` - the label used in the preset list.
    pub fn label(&self) -> String {
        if self.group.is_empty() {
            self.name.clone()
        } else {
            format!("{} ({})", self.name, self.group)
        }
    }

    /// JOSM's `getLocaleName`: the language override, else the translated name
    /// (contextual when `name_context` is set, with `fixPresetString`).
    pub fn localized_name(&self, tr: &dyn PresetTranslator) -> String {
        if let Some(text) = self.locale_names.get(tr.locale()) {
            return text.to_owned();
        }
        tr.text(
            self.name_context.as_deref(),
            &fix_preset_string(&self.name),
        )
    }

    /// [`Self::label`] with the name and every group segment localized.
    pub fn localized_label(&self, catalog: &PresetCatalog, tr: &dyn PresetTranslator) -> String {
        let group = catalog.localized_group_path(&self.group, tr);
        if group.is_empty() {
            self.localized_name(tr)
        } else {
            format!("{} ({})", self.localized_name(tr), group)
        }
    }

    /// JOSM's `getName`: the localized group path joined by `/` and the
    /// localized preset name. Used as the selector's tie-break order.
    pub fn localized_full_name(&self, catalog: &PresetCatalog, tr: &dyn PresetTranslator) -> String {
        let mut segments = Vec::new();
        let mut path = String::new();
        for segment in self.group.split(" / ").filter(|segment| !segment.is_empty()) {
            if !path.is_empty() {
                path.push_str(" / ");
            }
            path.push_str(segment);
            segments.push(catalog.group_name(&path, tr));
        }
        segments.push(self.localized_name(tr));
        segments.join("/")
    }

    /// The URL of `links[index]` in the display language: JOSM resolves
    /// `locale_href` before `href`.
    pub fn localized_link(&self, index: usize, tr: &dyn PresetTranslator) -> Option<String> {
        let url = self.links.get(index)?;
        if let Some(info) = self.link_info.get(index)
            && let Some(href) = info.locale_hrefs.get(tr.locale())
        {
            return Some(href.to_owned());
        }
        Some(url.clone())
    }

    /// The identity used to detect a custom preset that clashes with a loaded
    /// one: the group path, name and accepted types. JOSM presets have no id
    /// attribute, so this is the stable key derived from the document.
    pub fn id(&self) -> String {
        let mut types: Vec<&str> = self.types.iter().map(|kind| kind.name()).collect();
        types.sort_unstable();
        if self.group.is_empty() {
            format!("{} [{}]", self.name, types.join(","))
        } else {
            format!("{} / {} [{}]", self.group, self.name, types.join(","))
        }
    }

    pub fn matches_kind(&self, kind: PresetKind) -> bool {
        self.types.is_empty() || self.types.contains(&kind)
    }

    /// JOSM's `TaggingPreset.matches`: the `match_expression` (when present)
    /// must pass, then every vetoing condition must pass and at least one
    /// condition must positively match (`TaggingPresetItem.matches`).
    pub fn matches_tags(&self, tags: &Tags) -> bool {
        if let Some(query) = &self.match_query
            && !query.matches_tags(tags)
        {
            return false;
        }
        let mut positive = false;
        for condition in &self.conditions {
            match condition.evaluate(tags) {
                Some(false) => return false,
                Some(true) => positive = true,
                None => {}
            }
        }
        positive
    }

    pub fn matches(&self, tags: &Tags, kind: PresetKind) -> bool {
        self.matches_kind(kind) && self.matches_tags(tags)
    }

    /// Case-insensitive match on name, group, fixed tags or field labels.
    /// Combo/multiselect choices are only searched when the field is
    /// `values_searchable`, like JOSM's preset selector.
    pub fn matches_query(&self, query: &str) -> bool {
        let query = query.trim().to_ascii_lowercase();
        if query.is_empty() {
            return true;
        }
        let in_text = |text: &str| text.to_ascii_lowercase().contains(&query);
        in_text(&self.name)
            || in_text(&self.group)
            || self.fixed_tags.iter().any(|(key, value)| {
                in_text(key) || in_text(value) || in_text(&format!("{key}={value}"))
            })
            || self.fields.iter().any(|field| {
                in_text(&field.key)
                    || in_text(&field.label)
                    || (field.values_searchable
                        && matches!(
                            field.kind,
                            FieldKind::Combo { .. } | FieldKind::MultiSelect { .. }
                        )
                        && field
                            .values()
                            .iter()
                            .any(|value| in_text(&field.display_value(value))))
            })
    }

    /// [`Self::matches_query`] over the localized name, group path, field
    /// labels and searchable display values.
    pub fn matches_query_with(
        &self,
        query: &str,
        catalog: &PresetCatalog,
        tr: &dyn PresetTranslator,
    ) -> bool {
        let query = query.trim().to_ascii_lowercase();
        if query.is_empty() {
            return true;
        }
        let in_text = |text: &str| text.to_ascii_lowercase().contains(&query);
        in_text(&self.localized_name(tr))
            || in_text(&catalog.localized_group_path(&self.group, tr))
            || self.fixed_tags.iter().any(|(key, value)| {
                in_text(key) || in_text(value) || in_text(&format!("{key}={value}"))
            })
            || self.fields.iter().any(|field| {
                in_text(&field.key)
                    || in_text(&field.localized_label(tr))
                    || (field.values_searchable
                        && matches!(
                            field.kind,
                            FieldKind::Combo { .. } | FieldKind::MultiSelect { .. }
                        )
                        && field
                            .values()
                            .iter()
                            .any(|value| in_text(&field.display_value_with(value, tr))))
            })
    }

    /// The tags shown next to the preset's name: fixed tags plus field keys.
    pub fn tag_summary(&self) -> String {
        let mut parts: Vec<String> = self
            .fixed_tags
            .iter()
            .map(|(key, value)| format!("{key}={value}"))
            .collect();
        let mut fields = Vec::new();
        for field in &self.fields {
            field.keyed_fields(&mut fields);
        }
        for field in fields {
            if !parts
                .iter()
                .any(|part| part.starts_with(&format!("{}==", field.key)))
            {
                parts.push(format!("{}=", field.key));
            }
        }
        parts.join(", ")
    }

    /// Applies the preset: fixed tags always, then the field values the user
    /// entered. An empty value removes the tag (JOSM turns it into a
    /// `ChangePropertyCommand` with an empty value); a check writes its on or
    /// off value.
    pub fn apply(&self, tags: &mut Tags, values: &HashMap<String, String>) {
        for (key, value) in &self.fixed_tags {
            if value.is_empty() {
                tags.remove(key);
            } else {
                tags.put(key.clone(), value.clone());
            }
        }
        for field in &self.fields {
            apply_field(field, tags, values);
        }
    }

    /// The initial form values: existing tags of `tags`, else the defaults.
    pub fn initial_values(&self, tags: Option<&Tags>) -> HashMap<String, String> {
        self.initial_values_with(tags, &HashMap::new(), false, false, 0)
    }

    /// [`Self::initial_values`] with JOSM's session state: the last value per
    /// key (`use_last_as_default`), whether the preset already matched the
    /// selection, the "fill default values" preference and the selected
    /// auto-increment step.
    pub fn initial_values_with(
        &self,
        tags: Option<&Tags>,
        last_values: &HashMap<String, String>,
        preset_initially_matches: bool,
        fill_default: bool,
        auto_increment_selected: i32,
    ) -> HashMap<String, String> {
        let tag_maps: Vec<&Tags> = tags.into_iter().collect();
        self.form_values(
            &tag_maps,
            last_values,
            preset_initially_matches,
            fill_default,
            auto_increment_selected,
        )
        .into_iter()
        .map(|(key, value)| (key, value.value))
        .collect()
    }

    /// The form state of every keyed field for a whole selection: the common
    /// value (or [`DIFFERENT_VALUE`] when they differ), the value an untouched
    /// field keeps, and the per-primitive usage the widgets offer choices
    /// from. This is JOSM's `determineTextUsage`/`determineBooleanUsage` plus
    /// `getInitialValue`, so a form over several primitives no longer shows
    /// only the first one.
    pub fn form_values(
        &self,
        tag_maps: &[&Tags],
        last_values: &HashMap<String, String>,
        preset_initially_matches: bool,
        fill_default: bool,
        auto_increment_selected: i32,
    ) -> HashMap<String, PresetFieldValue> {
        let mut values = HashMap::new();
        let mut fields = Vec::new();
        for field in &self.fields {
            field.keyed_fields(&mut fields);
        }
        for field in fields {
            let value = initial_field_value(
                field,
                tag_maps,
                last_values,
                preset_initially_matches,
                fill_default,
                auto_increment_selected,
            );
            values.insert(field.key.clone(), value);
        }
        values
    }
}

/// One field's initial value, following JOSM `Text.addToPanel`,
/// `ComboMultiSelect.getInitialValue` and `Check.addToPanel` over the whole
/// selection.
fn initial_field_value(
    field: &PresetField,
    tag_maps: &[&Tags],
    last_values: &HashMap<String, String>,
    preset_initially_matches: bool,
    fill_default: bool,
    auto_increment_selected: i32,
) -> PresetFieldValue {
    match &field.kind {
        FieldKind::Text { default }
        | FieldKind::Combo { default, .. }
        | FieldKind::MultiSelect { default, .. } => {
            let usage = PresetUsage::determine(tag_maps, &field.key);
            let mut value = String::new();
            let mut original = None;
            if usage.has_unique_value() {
                value = usage.first().unwrap_or_default().to_owned();
                original = Some(value.clone());
            } else if !usage.unused() {
                value = DIFFERENT_VALUE.to_owned();
                original = Some(value.clone());
            } else if !usage.had_keys || fill_default || field.use_last_as_default.is_force() {
                if matches!(field.kind, FieldKind::Text { .. })
                    && !field.auto_increment.is_empty()
                    && auto_increment_selected != 0
                    && field.auto_increment.contains(&auto_increment_selected)
                    && let Some(last) = last_values.get(&field.key)
                    && let Ok(number) = last.parse::<i64>()
                {
                    value = (number + i64::from(auto_increment_selected)).to_string();
                } else if !preset_initially_matches
                    && field.use_last_as_default.is_use()
                    && let Some(last) = last_values.get(&field.key)
                {
                    value = last.clone();
                } else {
                    value = default.clone().unwrap_or_default();
                }
            }
            PresetFieldValue {
                value,
                original,
                usage,
            }
        }
        FieldKind::Check {
            default,
            value_on,
            value_off,
            ..
        } => {
            let usage = PresetUsage::determine_boolean(tag_maps, &field.key);
            // JOSM takes the last key of the sorted map, not the first.
            let one_value = usage.values.keys().next_back().cloned();
            let mut def = *default;
            if def.is_some() && !fill_default && usage.had_keys {
                // A default only applies to untagged primitives unless the
                // user asked to fill defaults.
                def = None;
            }
            let state = if usage.values.len() < 2
                && (one_value.is_none()
                    || one_value.as_deref() == Some(value_on.as_str())
                    || one_value.as_deref() == Some(value_off.as_str()))
            {
                if one_value.as_deref() == Some(value_on.as_str()) || def == Some(true) {
                    value_on.clone()
                } else if one_value.as_deref() == Some(value_off.as_str()) || def == Some(false) {
                    value_off.clone()
                } else {
                    String::new()
                }
            } else {
                DIFFERENT_VALUE.to_owned()
            };
            // A check with an effective default is always applied, like JOSM
            // (`def != null` bypasses the unchanged check).
            let original = if def.is_some() {
                None
            } else {
                Some(state.clone())
            };
            PresetFieldValue {
                value: state,
                original,
                usage,
            }
        }
        FieldKind::CheckGroup { .. }
        | FieldKind::Space
        | FieldKind::Label { .. }
        | FieldKind::Optional { .. } => PresetFieldValue::default(),
    }
}

/// Writes one field's value, descending into a check group.
fn apply_field(field: &PresetField, tags: &mut Tags, values: &HashMap<String, String>) {
    if let FieldKind::CheckGroup { checks, .. } = &field.kind {
        for check in checks {
            apply_field(check, tags, values);
        }
        return;
    }
    if field.key.is_empty() {
        return;
    }
    let Some(value) = values.get(&field.key) else {
        return;
    };
    let value = field.normalize_value(value);
    match &field.kind {
        // JOSM writes the selected value: the on value, the off value, or a
        // removal for the unset state (an empty value).
        FieldKind::Check { .. } if !value.is_empty() => {
            tags.put(field.key.clone(), value);
        }
        _ if value.is_empty() => {
            tags.remove(&field.key);
        }
        _ => tags.put(field.key.clone(), value),
    }
}

/// One `<group>` of the preset menu: its full path and the metadata JOSM shows
/// in the menu (`icon`, `name_context`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PresetGroup {
    /// Full path joined with `" / "`, e.g. `Highways / Streets`.
    pub path: String,
    /// The last path segment (the menu label).
    pub name: String,
    pub icon: Option<String>,
    /// `name_context="…"`: translation context of the group name.
    pub name_context: Option<String>,
    /// `<language>.name="…"` overrides of the group name, by language code.
    pub locale_names: LocaleStrings,
    /// `regions="…"`: presets inside the group inherit these ISO3166 codes
    /// when they declare no regions of their own (JOSM's
    /// `TaggingPreset.regions()` walks up to the group).
    pub regions: Vec<String>,
    /// Whether the group declared `regions` itself.
    pub regions_declared: bool,
}

impl PresetGroup {
    /// The group name in the display language (JOSM's `TaggingPresetMenu.getName`).
    pub fn localized_name(&self, tr: &dyn PresetTranslator) -> String {
        if let Some(text) = self.locale_names.get(tr.locale()) {
            return text.to_owned();
        }
        tr.text(
            self.name_context.as_deref(),
            &fix_preset_string(&self.name),
        )
    }
}

/// One menu `<separator>` in a group (the empty group is the presets menu
/// itself). `before` is how many presets of that group preceded it, so the
/// menu can keep JOSM's separator-delimited sort segments.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PresetSeparator {
    pub group: String,
    pub before: usize,
}

/// One entry of a group's preset menu in document order: JOSM builds a `JMenu`
/// per group and adds presets, child group menus and separators as it reads
/// them, then sorts each separator-delimited segment as a whole.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PresetMenuEntry {
    /// The group whose menu holds the entry (empty for the root menu).
    pub group: String,
    pub entry: PresetMenuEntryKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PresetMenuEntryKind {
    /// An index into [`PresetCatalog::items`].
    Item(usize),
    /// A child group, by full path.
    Group(String),
    Separator,
}

/// One loaded preset document: the built-in catalogue or an XML file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PresetSource {
    /// Display name: "Built-in catalogue" or the file path.
    pub name: String,
    /// The file or directory entry, `None` for the embedded catalogue.
    pub path: Option<PathBuf>,
    /// Presets this source contributed to the catalogue.
    pub preset_count: usize,
    /// Why the file could not be used (or what was wrong with it), if anything.
    pub error: Option<String>,
    /// Conflict decisions: overridden or renamed presets.
    pub notes: Vec<String>,
}

/// One ranked search hit: the preset and JOSM's classification score (higher
/// is better).
#[derive(Clone, Copy, Debug)]
pub struct PresetSearchResult<'a> {
    pub item: &'a PresetItem,
    pub classification: i32,
}

/// One string the preset display looks up in the translation catalog: the
/// lookup context (JOSM's `trc` context, `None` for a plain `tr`), the text,
/// and whether `fixPresetString` doubles its apostrophes first.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct PresetTextKey {
    pub context: Option<String>,
    pub text: String,
    pub fixed: bool,
}

/// Every parsed preset, in document order.
#[derive(Clone, Debug, Default)]
pub struct PresetCatalog {
    pub items: Vec<PresetItem>,
    /// Non-fatal problems met while reading (unknown references, bad types).
    pub warnings: Vec<String>,
    /// Element names the reader skipped, with how often they occurred.
    pub skipped: Vec<(String, usize)>,
    /// The built-in catalogue and every loaded file, in load order.
    pub sources: Vec<PresetSource>,
    /// Every `<group>` in document order, without duplicates.
    pub groups: Vec<PresetGroup>,
    /// Menu separators, each placed among its group's presets.
    pub separators: Vec<PresetSeparator>,
    /// Each group's menu entries (presets, child groups, separators) in
    /// document order, for JOSM's interleaved menu sorting.
    pub menu: Vec<PresetMenuEntry>,
    /// Whether any loaded preset declares a `name_template`; when false the
    /// GUI skips building template contexts for display names.
    pub has_name_templates: bool,
}

impl PresetCatalog {
    /// Parses a JOSM preset XML document. A malformed document yields the
    /// items read so far instead of an error, like JOSM's forgiving reader.
    pub fn parse(text: &str) -> Self {
        let mut catalog = Self::default();
        let Some(root) = XmlParser::new(text).parse_document() else {
            catalog
                .warnings
                .push("empty or malformed preset XML".to_owned());
            return catalog;
        };
        if root.name != "presets" {
            catalog
                .warnings
                .push(format!("root element is <{}>, not <presets>", root.name));
            return catalog;
        }
        let chunks: HashMap<String, XmlNode> = root
            .children_named("chunk")
            .filter_map(|chunk| chunk.attr("id").map(|id| (id.to_owned(), chunk.clone())))
            .collect();
        let mut group_path = Vec::new();
        let mut group_counts = HashMap::new();
        catalog.walk(&root, &chunks, &mut group_path, &mut group_counts, 0);
        catalog
    }

    /// Records one skipped element so robustness problems stay visible
    /// without flooding the warnings with one line per occurrence.
    fn skip(&mut self, element: &str) {
        if let Some((_, count)) = self.skipped.iter_mut().find(|(name, _)| name == element) {
            *count += 1;
        } else {
            self.skipped.push((element.to_owned(), 1));
        }
    }

    /// Adds every XML file of a directory (or a single file).
    ///
    /// Each file is recorded as a [`PresetSource`] with its preset count and,
    /// when it cannot be used, its error. A file whose document yields no
    /// preset is skipped; a file that parses partially is loaded with the
    /// warning kept as its error. A preset whose [`PresetItem::id`] is already
    /// loaded is renamed with a ` (custom)` suffix unless the item carries
    /// `override="true"`, in which case it replaces the existing one. Returns
    /// the number of presets added (or replaced).
    pub fn add_path(&mut self, path: &Path) -> usize {
        let mut files = Vec::new();
        if path.is_dir() {
            match std::fs::read_dir(path) {
                Ok(entries) => {
                    let mut paths: Vec<PathBuf> = entries
                        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
                        .filter(|path| {
                            path.extension()
                                .and_then(|extension| extension.to_str())
                                .is_some_and(|extension| extension.eq_ignore_ascii_case("xml"))
                        })
                        .collect();
                    paths.sort();
                    files = paths;
                }
                Err(error) => {
                    let message = format!("cannot read {}: {error}", path.display());
                    self.warnings.push(message.clone());
                    self.sources.push(PresetSource {
                        name: path.display().to_string(),
                        path: Some(path.to_path_buf()),
                        error: Some(message),
                        ..PresetSource::default()
                    });
                    return 0;
                }
            }
        } else {
            files.push(path.to_path_buf());
        }
        let mut added = 0;
        // Ids already in the catalogue, so a 10k-item file does not rescan and
        // re-format every loaded id for every new item (quadratic before).
        let mut known_ids: HashMap<String, usize> = HashMap::new();
        for (index, item) in self.items.iter().enumerate() {
            known_ids.entry(item.id()).or_insert(index);
        }
        for file in files {
            let before_file = added;
            // Menu separators of this file are placed after the presets that
            // were already loaded into the same group.
            let mut base_counts: HashMap<String, usize> = HashMap::new();
            for item in &self.items {
                *base_counts.entry(item.group.clone()).or_insert(0) += 1;
            }
            let mut source = PresetSource {
                name: file.display().to_string(),
                path: Some(file.clone()),
                ..PresetSource::default()
            };
            match std::fs::read_to_string(&file) {
                Ok(text) => {
                    let parsed = Self::parse(&text);
                    if parsed.items.is_empty() {
                        let error = if parsed.warnings.is_empty() {
                            "no preset in the document".to_owned()
                        } else {
                            parsed.warnings.join("; ")
                        };
                        self.warnings.push(format!("{}: {error}", file.display()));
                        source.error = Some(error);
                        self.sources.push(source);
                        continue;
                    }
                    if !parsed.warnings.is_empty() {
                        source.error = Some(parsed.warnings.join("; "));
                        self.warnings.extend(
                            parsed
                                .warnings
                                .iter()
                                .map(|warning| format!("{}: {warning}", file.display())),
                        );
                    }
                    let mut index_map: Vec<usize> = Vec::with_capacity(parsed.items.len());
                    for mut item in parsed.items {
                        let id = item.id();
                        if let Some(index) = known_ids.get(&id).copied() {
                            if item.overrides {
                                self.items[index] = item;
                                source.notes.push(format!("overrides {id}"));
                                added += 1;
                                index_map.push(index);
                                continue;
                            }
                            let base = item.name.clone();
                            let mut suffix = 1;
                            loop {
                                item.name = if suffix == 1 {
                                    format!("{base} (custom)")
                                } else {
                                    format!("{base} (custom {suffix})")
                                };
                                if !known_ids.contains_key(&item.id()) {
                                    break;
                                }
                                suffix += 1;
                            }
                            source.notes.push(format!(
                                "renamed {id} to {} because the id is already loaded",
                                item.id()
                            ));
                        }
                        known_ids.insert(item.id(), self.items.len());
                        index_map.push(self.items.len());
                        self.items.push(item);
                        added += 1;
                    }
                    for group in parsed.groups {
                        match self
                            .groups
                            .iter_mut()
                            .find(|known| known.path == group.path)
                        {
                            Some(known) => {
                                if known.icon.is_none() {
                                    known.icon = group.icon;
                                }
                                if known.name_context.is_none() {
                                    known.name_context = group.name_context;
                                }
                                if !known.regions_declared && group.regions_declared {
                                    known.regions = group.regions;
                                    known.regions_declared = true;
                                }
                            }
                            None => self.groups.push(group),
                        }
                    }
                    for entry in parsed.menu {
                        let group = entry.group;
                        let entry = match entry.entry {
                            PresetMenuEntryKind::Item(index) => {
                                PresetMenuEntryKind::Item(index_map[index])
                            }
                            other => other,
                        };
                        self.menu.push(PresetMenuEntry { group, entry });
                    }
                    self.has_name_templates |= parsed.has_name_templates;
                    for mut separator in parsed.separators {
                        separator.before += base_counts.get(&separator.group).copied().unwrap_or(0);
                        self.separators.push(separator);
                    }
                    source.preset_count = added - before_file;
                }
                Err(error) => {
                    let message = format!("cannot read {}: {error}", file.display());
                    self.warnings.push(message.clone());
                    source.error = Some(message);
                }
            }
            self.sources.push(source);
        }
        added
    }

    /// Loads preset files from `paths` on top of the embedded catalogue.
    pub fn load_from(paths: &[PathBuf]) -> Self {
        let mut catalog = Self::embedded().clone();
        for path in paths {
            catalog.add_path(path);
        }
        catalog
    }

    /// Loads the built-in catalog plus every installed preset.
    ///
    /// `ROSM_PRESETS_DIR` names the preset directory; `ROSM_PRESETS` is a
    /// `:`-separated list of files or directories (compatibility). Without
    /// either, the user preset directories of ROSM and JOSM are read. The
    /// embedded catalog always comes first, so the editor works without any
    /// preset file on disk.
    pub fn load_installed() -> Self {
        Self::load_from(&installed_preset_paths())
    }

    /// The full JOSM catalogue vendored with the sources, parsed once and
    /// shared. Falls back to [`BUILTIN_PRESETS_XML`] when the full document
    /// yields no preset at all.
    pub fn embedded() -> &'static Self {
        static CATALOG: OnceLock<PresetCatalog> = OnceLock::new();
        CATALOG.get_or_init(|| {
            let mut catalog = Self::parse(FULL_PRESETS_XML);
            if catalog.items.is_empty() {
                catalog = Self::parse(BUILTIN_PRESETS_XML);
            }
            catalog.sources.push(PresetSource {
                name: "Built-in catalogue".to_owned(),
                path: None,
                preset_count: catalog.items.len(),
                error: None,
                notes: Vec::new(),
            });
            catalog
        })
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// Every preset matching `query`, in catalog order.
    pub fn search(&self, query: &str) -> Vec<&PresetItem> {
        self.items
            .iter()
            .filter(|item| item.matches_query(query))
            .collect()
    }

    /// The presets matching `query`, ranked like JOSM's preset selector:
    /// name match 300, group match 200 and tag match 100, plus the favorite
    /// boost (`favorites` maps a preset id to JOSM's `favoriteIndex`).
    ///
    /// Matching is case-insensitive, de-accented and punctuation-free over the
    /// preset name, its group names, its keys, the display values of
    /// `values_searchable` fields, its fixed tag values and its role keys.
    /// `query` may be `group/name` to constrain the group. An empty query
    /// matches every preset (JOSM's empty word matches everything).
    pub fn ranked_search(
        &self,
        query: &str,
        search_in_tags: bool,
        favorites: &HashMap<String, i32>,
    ) -> Vec<PresetSearchResult<'_>> {
        self.ranked_search_with(query, search_in_tags, favorites, &NoTranslation)
    }

    /// [`Self::ranked_search`] with preset names, group names and searchable
    /// values translated for the display language, like JOSM's
    /// `PresetClassification` (which is built from `getLocaleName` and
    /// `getDisplayValues`).
    pub fn ranked_search_with(
        &self,
        query: &str,
        search_in_tags: bool,
        favorites: &HashMap<String, i32>,
        tr: &dyn PresetTranslator,
    ) -> Vec<PresetSearchResult<'_>> {
        let query = query.to_lowercase();
        let (group_words, name_words) = match query.rfind('/') {
            Some(slash) => {
                let groups = query[..slash]
                    .split(|ch: char| ch.is_whitespace() || ch == '/')
                    .collect::<Vec<_>>();
                let names = split_whitespace_java(&query[slash + 1..]);
                (Some(groups), names)
            }
            None => (None, split_whitespace_java(&query)),
        };
        let group_words: Option<Vec<String>> =
            group_words.map(|words| words.into_iter().map(simplify_search_string).collect());
        let name_words: Vec<String> = name_words.into_iter().map(simplify_search_string).collect();
        let mut results = Vec::new();
        for item in &self.items {
            let classification = classify_preset(
                self,
                item,
                group_words.as_deref(),
                &name_words,
                search_in_tags,
                favorites.get(&item.id()).copied().unwrap_or(0),
                tr,
            );
            if classification > 0 {
                results.push(PresetSearchResult {
                    item,
                    classification,
                });
            }
        }
        results.sort_by(|left, right| {
            right
                .classification
                .cmp(&left.classification)
                .then_with(|| left.item.name.cmp(&right.item.name))
        });
        results
    }

    /// Every preset that matches a primitive with `tags` and `kind`, most
    /// specific (most positively matching conditions) first, then document
    /// order, as JOSM's preset selector orders them.
    pub fn matching(&self, tags: &Tags, kind: PresetKind) -> Vec<&PresetItem> {
        let mut matched: Vec<(usize, &PresetItem)> = self
            .items
            .iter()
            .filter(|item| item.matches(tags, kind))
            .map(|item| {
                let score = item
                    .conditions
                    .iter()
                    .filter(|condition| matches!(condition.evaluate(tags), Some(true)))
                    .count();
                (score, item)
            })
            .collect();
        matched.sort_by_key(|a| std::cmp::Reverse(a.0));
        matched.into_iter().map(|(_, item)| item).collect()
    }

    /// The member roles a relation with `tags` is expected to have: every
    /// `<roles>` list of the matching relation/multipolygon presets, most
    /// specific preset first, without repeating a role value.
    pub fn relation_roles<'a>(&'a self, tags: &Tags) -> Vec<&'a PresetRole> {
        let mut matched: Vec<(usize, &PresetItem)> = self
            .items
            .iter()
            .filter(|item| {
                !item.roles.is_empty()
                    && (item.matches_kind(PresetKind::Relation)
                        || item.matches_kind(PresetKind::Multipolygon))
                    && item.matches_tags(tags)
            })
            .map(|item| {
                let score = item
                    .conditions
                    .iter()
                    .filter(|condition| matches!(condition.evaluate(tags), Some(true)))
                    .count();
                (score, item)
            })
            .collect();
        matched.sort_by_key(|a| std::cmp::Reverse(a.0));
        let mut roles: Vec<&PresetRole> = Vec::new();
        for (_, item) in matched {
            for role in &item.roles {
                if !roles.iter().any(|known| known.key == role.key) {
                    roles.push(role);
                }
            }
        }
        roles
    }

    /// The localized name of one group path (the last segment's name).
    pub fn group_name(&self, path: &str, tr: &dyn PresetTranslator) -> String {
        match self.groups.iter().find(|group| group.path == path) {
            Some(group) => group.localized_name(tr),
            None => path.rsplit(" / ").next().unwrap_or(path).to_owned(),
        }
    }

    /// A full group path with every segment localized.
    pub fn localized_group_path(&self, path: &str, tr: &dyn PresetTranslator) -> String {
        let mut names = Vec::new();
        let mut current = String::new();
        for segment in path.split(" / ").filter(|segment| !segment.is_empty()) {
            if !current.is_empty() {
                current.push_str(" / ");
            }
            current.push_str(segment);
            names.push(self.group_name(&current, tr));
        }
        names.join(" / ")
    }

    /// Every string the preset display looks up in the translation catalog
    /// (names, group names, field labels, labels, preset links, roles, link
    /// texts, combo/multiselect display values and short descriptions), in a
    /// stable order. The catalog generator filters JOSM's `.lang` data with
    /// this list.
    pub fn translatable_strings(&self) -> Vec<PresetTextKey> {
        let mut out = Vec::new();
        for group in &self.groups {
            push_text_key(&mut out, group.name_context.as_deref(), &group.name, true);
        }
        for item in &self.items {
            push_text_key(&mut out, item.name_context.as_deref(), &item.name, true);
            for field in &item.fields {
                collect_field_text_keys(field, &mut out);
            }
            for link in &item.preset_links {
                push_text_key(&mut out, link.text_context.as_deref(), &link.text, true);
            }
            for role in &item.roles {
                push_text_key(&mut out, role.text_context.as_deref(), &role.text, true);
            }
            for (index, _) in item.links.iter().enumerate() {
                if let Some(info) = item.link_info.get(index) {
                    push_text_key(&mut out, info.text_context.as_deref(), &info.text, true);
                }
            }
        }
        out.sort();
        out.dedup();
        out
    }

    /// The regions that apply to `item`: its own `regions`, or the nearest
    /// enclosing group's (JOSM's `TaggingPreset.regions()` inherits from the
    /// group chain). `None` means the preset is not region-specific.
    /// `exclude_regions` is never inherited.
    pub fn effective_regions<'a>(&'a self, item: &'a PresetItem) -> Option<&'a [String]> {
        if item.regions_declared {
            return Some(&item.regions);
        }
        let mut path = item.group.as_str();
        loop {
            if let Some(group) = self.groups.iter().find(|group| group.path == path)
                && group.regions_declared
            {
                return Some(&group.regions);
            }
            match path.rsplit_once(" / ") {
                Some((parent, _)) => path = parent,
                None => return None,
            }
        }
    }

    /// The first preset with a `name_template` that applies to the root of
    /// `context`, like JOSM's `TaggingPresetNameTemplateList.findPresetTemplate`:
    /// the type must match, then the `name_template_filter` (or the preset's
    /// own tag matching when there is no filter).
    pub fn name_template_for(&self, context: &TemplatePrimitives) -> Option<&PresetItem> {
        let primitive = context.root();
        self.name_template_for_view(primitive.kind, primitive.id, &primitive.tags)
    }

    fn name_template_for_view(
        &self,
        kind: PresetKind,
        id: i64,
        tags: &Tags,
    ) -> Option<&PresetItem> {
        self.items.iter().find(|item| {
            item.name_template.is_some()
                && item.matches_kind(kind)
                && match &item.name_template_filter {
                    Some(filter) => filter.matches_view(kind.name(), id, tags),
                    None => item.matches_tags(tags),
                }
        })
    }

    /// [`Self::format_name`] for a primitive in a data set: the template
    /// context is only built (bounded by `budget`) when the template really
    /// has a context switch, so plain templates stay cheap.
    pub fn format_name_for(
        &self,
        data: &DataSet,
        root: Primitive,
        budget: usize,
    ) -> Option<String> {
        self.format_name_for_locale(data, root, budget, &[])
    }

    /// [`Self::format_name_for`] with the language's `name:<code>` prefixes
    /// for `special:localname` (JOSM's `getLocalName`).
    pub fn format_name_for_locale(
        &self,
        data: &DataSet,
        root: Primitive,
        budget: usize,
        name_prefixes: &[String],
    ) -> Option<String> {
        if !self.has_name_templates {
            return None;
        }
        let (kind, id, tags) = match root {
            Primitive::Node(id) => {
                let node = data.node(id)?;
                (PresetKind::Node, id, &node.tags)
            }
            Primitive::Way(id) => {
                let way = data.way(id)?;
                let kind = if way.is_closed() {
                    PresetKind::ClosedWay
                } else {
                    PresetKind::Way
                };
                (kind, id, &way.tags)
            }
            Primitive::Relation(id) => {
                let relation = data.relation(id)?;
                let kind = if relation.tags.get("type") == Some("multipolygon") {
                    PresetKind::Multipolygon
                } else {
                    PresetKind::Relation
                };
                (kind, id, &relation.tags)
            }
        };
        let item = self.name_template_for_view(kind, id, tags)?;
        let template = item.name_template.as_ref()?;
        let context = if template.has_context_switch() {
            TemplatePrimitives::from_dataset(data, root, budget)
        } else {
            TemplatePrimitives::single(data, root)
        };
        Some(template.render_context(&context.with_name_prefixes(name_prefixes)))
    }

    /// The name JOSM's name formatter would show for the root primitive of
    /// `context`, when a preset name template applies.
    pub fn format_name(&self, context: &TemplatePrimitives) -> Option<String> {
        let item = self.name_template_for(context)?;
        let template = item.name_template.as_ref()?;
        Some(template.render_context(context))
    }

    fn walk(
        &mut self,
        node: &XmlNode,
        chunks: &HashMap<String, XmlNode>,
        group_path: &mut Vec<String>,
        group_counts: &mut HashMap<String, usize>,
        depth: usize,
    ) {
        if depth > 16 {
            self.warnings.push("preset nesting is too deep".to_owned());
            return;
        }
        for child in &node.children {
            match child.name.as_str() {
                "group" => {
                    let name = child.attr("name").unwrap_or("").to_owned();
                    let parent_group = group_path.join(" / ");
                    group_path.push(name);
                    let path = group_path.join(" / ");
                    self.menu.push(PresetMenuEntry {
                        group: parent_group,
                        entry: PresetMenuEntryKind::Group(path.clone()),
                    });
                    if !self.groups.iter().any(|group| group.path == path) {
                        self.groups.push(PresetGroup {
                            name: group_path.last().cloned().unwrap_or_default(),
                            path: path.clone(),
                            icon: child.attr("icon").map(str::to_owned),
                            name_context: child.attr("name_context").map(str::to_owned),
                            locale_names: LocaleStrings::from_node(child, "name"),
                            regions: split_regions(child.attr("regions")),
                            regions_declared: child.attr("regions").is_some(),
                        });
                    }
                    self.walk(child, chunks, group_path, group_counts, depth + 1);
                    group_path.pop();
                }
                "item" => {
                    if let Some(item) = self.parse_item(child, chunks, group_path, depth) {
                        if item.name_template.is_some() {
                            self.has_name_templates = true;
                        }
                        let group = group_path.join(" / ");
                        self.menu.push(PresetMenuEntry {
                            group: group.clone(),
                            entry: PresetMenuEntryKind::Item(self.items.len()),
                        });
                        self.items.push(item);
                        *group_counts.entry(group).or_insert(0) += 1;
                    }
                }
                "separator" => {
                    // A menu separator, not a field: JOSM adds a
                    // TaggingPresetSeparator to the current group's menu.
                    let group = group_path.join(" / ");
                    let before = group_counts.get(&group).copied().unwrap_or(0);
                    self.menu.push(PresetMenuEntry {
                        group: group.clone(),
                        entry: PresetMenuEntryKind::Separator,
                    });
                    self.separators.push(PresetSeparator { group, before });
                }
                "chunk" => {}
                other => self.skip(other),
            }
        }
    }

    fn parse_item(
        &mut self,
        node: &XmlNode,
        chunks: &HashMap<String, XmlNode>,
        group_path: &[String],
        depth: usize,
    ) -> Option<PresetItem> {
        let name = node.attr("name").unwrap_or("").to_owned();
        if name.is_empty() {
            self.warnings.push("<item> without a name".to_owned());
            return None;
        }
        let match_expression = node.attr("match_expression").map(str::to_owned);
        let match_query = match &match_expression {
            Some(text) => match SearchQuery::parse(text) {
                Ok(query) => Some(query),
                Err(error) => {
                    self.warnings.push(format!(
                        "preset {name:?}: invalid match_expression {text:?}: {error}"
                    ));
                    None
                }
            },
            None => None,
        };
        let name_template = match node.attr("name_template") {
            Some(pattern) => match ValueTemplate::parse(pattern) {
                Ok(template) => Some(template),
                Err(error) => {
                    self.warnings.push(format!(
                        "preset {name:?}: invalid name_template {pattern:?}: {error}"
                    ));
                    None
                }
            },
            None => None,
        };
        let name_template_filter = match node.attr("name_template_filter") {
            Some(filter) => match SearchQuery::parse(filter) {
                Ok(query) => Some(query),
                Err(error) => {
                    self.warnings.push(format!(
                        "preset {name:?}: invalid name_template_filter {filter:?}: {error}"
                    ));
                    None
                }
            },
            None => None,
        };
        let mut item = PresetItem {
            name,
            group: group_path.join(" / "),
            icon: node.attr("icon").map(str::to_owned),
            regions: split_regions(node.attr("regions")),
            exclude_regions: node.attr("exclude_regions") == Some("true"),
            regions_declared: node.attr("regions").is_some(),
            match_expression,
            match_query,
            overrides: node.attr("override") == Some("true"),
            name_context: node.attr("name_context").map(str::to_owned),
            locale_names: LocaleStrings::from_node(node, "name"),
            name_template,
            name_template_filter,
            preset_name_label: node.attr("preset_name_label") == Some("true"),
            ..PresetItem::default()
        };
        if let Some(types) = node.attr("type") {
            for name in types.split(',') {
                match PresetKind::from_name(name) {
                    Some(kind) if !item.types.contains(&kind) => item.types.push(kind),
                    Some(_) => {}
                    None => self.warnings.push(format!("unknown preset type {name:?}")),
                }
            }
        }
        let mut budget = MAX_PRESET_PARTS;
        self.parse_parts(&node.children, chunks, &mut item, depth, &mut budget);
        Some(item)
    }

    /// Reads the field/tag elements of an item or chunk, expanding references.
    fn parse_parts(
        &mut self,
        parts: &[XmlNode],
        chunks: &HashMap<String, XmlNode>,
        item: &mut PresetItem,
        depth: usize,
        budget: &mut usize,
    ) {
        if depth > 16 {
            return;
        }
        for part in parts {
            if *budget == 0 {
                self.warnings
                    .push("preset chunk expansion is too large".to_owned());
                return;
            }
            *budget -= 1;
            match part.name.as_str() {
                "key" => {
                    let Some(key) = part.attr("key") else {
                        continue;
                    };
                    let value = part.attr("value").map(str::to_owned);
                    if part.attr("regions").is_some() {
                        item.key_regions.push(PresetKeyRegion {
                            key: key.to_owned(),
                            value: value.clone(),
                            regions: split_regions(part.attr("regions")),
                            exclude_regions: part.attr("exclude_regions") == Some("true"),
                            regions_declared: true,
                        });
                    }
                    let mode = MatchMode::parse(
                        part.attr("match").unwrap_or(""),
                        MatchMode::KeyValueRequired,
                    );
                    if let Some(value) = &value {
                        item.fixed_tags.push((key.to_owned(), value.clone()));
                    }
                    item.conditions.push(PresetCondition::Key {
                        key: key.to_owned(),
                        value,
                        mode,
                    });
                }
                "text" | "combo" | "multiselect" | "check" => {
                    let mut warnings = Vec::new();
                    if let Some(field) = parse_field(part, chunks, &mut warnings) {
                        item.conditions.push(PresetCondition::Field {
                            key: field.key.clone(),
                            values: field.values(),
                            mode: field.match_mode,
                        });
                        item.fields.push(field);
                    }
                    self.warnings.extend(warnings);
                }
                "roles" => {
                    for role in part.children_named("role") {
                        match parse_role(role) {
                            Some(role) => {
                                if !item.roles.iter().any(|existing| {
                                    existing.key == role.key && existing.text == role.text
                                }) {
                                    item.roles.push(role);
                                }
                            }
                            None => self
                                .warnings
                                .push("<role> without a key attribute".to_owned()),
                        }
                    }
                }
                "reference" => {
                    let Some(reference) = part.attr("ref") else {
                        continue;
                    };
                    match chunks.get(reference) {
                        Some(chunk) => {
                            self.parse_parts(
                                &chunk.children,
                                chunks,
                                item,
                                depth + 1,
                                budget,
                            );
                        }
                        None => self
                            .warnings
                            .push(format!("unknown preset chunk {reference:?}")),
                    }
                }
                "space" | "separator" | "item_separator" => item.fields.push(PresetField {
                    kind: FieldKind::Space,
                    ..PresetField::default()
                }),
                "label" => item.fields.push(PresetField {
                    kind: FieldKind::Label {
                        text: part.attr("text").unwrap_or("").to_owned(),
                    },
                    text_context: part.attr("text_context").map(str::to_owned),
                    icon: part.attr("icon").map(str::to_owned),
                    icon_size: icon_size(part).unwrap_or(16),
                    ..PresetField::default()
                }),
                "optional" => {
                    // JOSM's Optional is a TextItem label only: it does not
                    // wrap or disable the fields that follow it.
                    item.fields.push(PresetField {
                        kind: FieldKind::Optional {
                            text: part
                                .attr("text")
                                .unwrap_or("Optional Attributes:")
                                .to_owned(),
                        },
                        text_context: part.attr("text_context").map(str::to_owned),
                        icon: part.attr("icon").map(str::to_owned),
                        icon_size: icon_size(part).unwrap_or(16),
                        ..PresetField::default()
                    });
                    self.parse_parts(&part.children, chunks, item, depth + 1, budget);
                }
                "checkgroup" => {
                    let columns = part
                        .attr("columns")
                        .and_then(|columns| columns.parse::<usize>().ok())
                        .filter(|columns| *columns > 0)
                        .unwrap_or(1);
                    let mut checks = Vec::new();
                    let mut conditions = Vec::new();
                    let mut warnings = Vec::new();
                    for child in &part.children {
                        if child.name == "check" {
                            if let Some(field) = parse_field(child, chunks, &mut warnings) {
                                conditions.push(PresetCondition::Field {
                                    key: field.key.clone(),
                                    values: field.values(),
                                    mode: field.match_mode,
                                });
                                checks.push(field);
                            }
                        } else {
                            warnings.push(format!(
                                "<{}> inside <checkgroup> is not supported",
                                child.name
                            ));
                        }
                    }
                    self.warnings.extend(warnings);
                    // CheckGroup.matches: true when any check matches,
                    // neutral otherwise.
                    if !conditions.is_empty() {
                        item.conditions.push(PresetCondition::AnyOf(conditions));
                    }
                    item.fields.push(PresetField {
                        kind: FieldKind::CheckGroup { columns, checks },
                        ..PresetField::default()
                    });
                }
                "preset_link" => {
                    if let Some(preset_name) = part.attr("preset_name") {
                        item.preset_links.push(PresetLink {
                            preset_name: preset_name.to_owned(),
                            text: part.attr("text").unwrap_or(preset_name).to_owned(),
                            text_context: part.attr("text_context").map(str::to_owned),
                            locale_texts: LocaleStrings::from_node(part, "text"),
                        });
                    }
                }
                "link" => {
                    // The help link JOSM shows: the OSM wiki page, or the
                    // external href. Resolved to a URL here so the form and
                    // the search details can open it directly.
                    let url = if let Some(wiki) = part.attr("wiki") {
                        Some(format!(
                            "https://wiki.openstreetmap.org/wiki/{}",
                            wiki.trim_start_matches('/')
                        ))
                    } else {
                        part.attr("href").map(str::to_owned)
                    };
                    if let Some(url) = url {
                        item.links.push(url);
                        item.link_info.push(PresetLinkInfo {
                            text: part.attr("text").unwrap_or("").to_owned(),
                            text_context: part.attr("text_context").map(str::to_owned),
                            locale_texts: LocaleStrings::from_node(part, "text"),
                            locale_hrefs: LocaleStrings::from_node(part, "href"),
                        });
                    }
                }
                other => self.skip(other),
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Preset selector ranking (JOSM's TaggingPresetSelector)
// ---------------------------------------------------------------------------

/// The favorite boost JOSM gives the preset selected last (and decrements
/// for every other favorite on each new selection).
pub const CLASSIFICATION_IN_FAVORITES: i32 = 300;
const CLASSIFICATION_NAME_MATCH: i32 = 300;
const CLASSIFICATION_GROUP_MATCH: i32 = 200;
const CLASSIFICATION_TAGS_MATCH: i32 = 100;

/// Java `Pattern.split(text, -1)` on `\s`: one empty entry for empty input and
/// a kept trailing empty entry.
fn split_whitespace_java(text: &str) -> Vec<&str> {
    text.split(|ch: char| ch.is_whitespace()).collect()
}

/// JOSM `PresetClassification.simplifyString`: de-accent, lowercase and drop
/// punctuation.
fn simplify_search_string(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars().flat_map(|ch| ch.to_lowercase()) {
        match ch {
            'æ' => out.push_str("ae"),
            'œ' => out.push_str("oe"),
            'ß' => out.push_str("ss"),
            'þ' => out.push_str("th"),
            _ => {
                let plain = deaccent_char(ch);
                if plain.is_alphanumeric() || plain.is_whitespace() {
                    out.push(plain);
                }
            }
        }
    }
    out
}

/// The base letter of a Latin character with a diacritic; other characters
/// stay unchanged.
fn deaccent_char(ch: char) -> char {
    match ch {
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' | 'ă' | 'ą' | 'ǎ' => 'a',
        'ç' | 'ć' | 'č' | 'ĉ' | 'ċ' => 'c',
        'ď' | 'đ' | 'ð' => 'd',
        'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' => 'e',
        'ĝ' | 'ğ' | 'ġ' | 'ģ' => 'g',
        'ĥ' | 'ħ' => 'h',
        'ì' | 'í' | 'î' | 'ï' | 'ĩ' | 'ī' | 'ĭ' | 'į' | 'ı' | 'ǐ' => 'i',
        'ĵ' => 'j',
        'ķ' => 'k',
        'ĺ' | 'ļ' | 'ľ' | 'ł' | 'ŀ' => 'l',
        'ñ' | 'ń' | 'ņ' | 'ň' | 'ŉ' => 'n',
        'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' | 'ŏ' | 'ő' | 'ǒ' => 'o',
        'ŕ' | 'ŗ' | 'ř' => 'r',
        'ś' | 'ŝ' | 'ş' | 'š' | 'ș' => 's',
        'ţ' | 'ť' | 'ŧ' | 'ț' => 't',
        'ù' | 'ú' | 'û' | 'ü' | 'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' | 'ǔ' => 'u',
        'ŵ' => 'w',
        'ý' | 'ÿ' | 'ŷ' => 'y',
        'ź' | 'ż' | 'ž' => 'z',
        other => other,
    }
}

/// JOSM `PresetClassification.isMatching`: every word must occur; a word at
/// the start of a value scores 2, elsewhere 1, no occurrence scores 0.
fn search_score(values: &[String], words: &[String]) -> i32 {
    let mut sum = 0;
    for word in words {
        let mut found = false;
        let mut found_first = false;
        for value in values {
            match value.find(word.as_str()) {
                Some(0) => {
                    found_first = true;
                    break;
                }
                Some(_) => found = true,
                None => {}
            }
        }
        if found_first {
            sum += 2;
        } else if found {
            sum += 1;
        } else {
            return 0;
        }
    }
    sum
}

/// One preset's score (JOSM `PresetClassifications.getMatchingPresets`).
fn classify_preset(
    catalog: &PresetCatalog,
    item: &PresetItem,
    group_words: Option<&[String]>,
    name_words: &[String],
    search_in_tags: bool,
    favorite_index: i32,
    tr: &dyn PresetTranslator,
) -> i32 {
    let mut groups: Vec<String> = Vec::new();
    let mut group_path = String::new();
    for segment in item
        .group
        .split(" / ")
        .filter(|segment| !segment.is_empty())
    {
        if !group_path.is_empty() {
            group_path.push_str(" / ");
        }
        group_path.push_str(segment);
        // JOSM adds every ancestor group's localized name words.
        for word in catalog.group_name(&group_path, tr).split_whitespace() {
            let simplified = simplify_search_string(word);
            if !groups.contains(&simplified) {
                groups.push(simplified);
            }
        }
    }
    let mut names: Vec<String> = Vec::new();
    for word in item.localized_name(tr).split_whitespace() {
        let simplified = simplify_search_string(word);
        if !names.contains(&simplified) {
            names.push(simplified);
        }
    }
    let mut tags: Vec<String> = Vec::new();
    let push_tag = |text: &str, tags: &mut Vec<String>| {
        let simplified = simplify_search_string(text);
        if !simplified.is_empty() && !tags.contains(&simplified) {
            tags.push(simplified);
        }
    };
    let mut fields = Vec::new();
    for field in &item.fields {
        field.keyed_fields(&mut fields);
    }
    for field in fields {
        push_tag(&field.key, &mut tags);
        if field.values_searchable
            && matches!(
                field.kind,
                FieldKind::Combo { .. } | FieldKind::MultiSelect { .. }
            )
        {
            for value in field.values() {
                push_tag(&field.display_value_with(&value, tr), &mut tags);
            }
        }
    }
    for (key, value) in &item.fixed_tags {
        push_tag(key, &mut tags);
        push_tag(value, &mut tags);
    }
    for role in &item.roles {
        push_tag(&role.key, &mut tags);
    }
    if let Some(group_words) = group_words
        && search_score(&groups, group_words) == 0
    {
        return 0;
    }
    let match_name = search_score(&names, name_words);
    let mut classification = 0;
    if match_name == 0 {
        if group_words.is_none() {
            let group_match = search_score(&groups, name_words);
            if group_match > 0 {
                classification = CLASSIFICATION_GROUP_MATCH + group_match;
            }
        }
        if classification == 0 && search_in_tags {
            let tags_match = search_score(&tags, name_words);
            if tags_match > 0 {
                classification = CLASSIFICATION_TAGS_MATCH + tags_match;
            }
        }
    } else {
        classification = CLASSIFICATION_NAME_MATCH + match_name;
    }
    if classification > 0 {
        classification += favorite_index;
    }
    classification
}

/// Reads one `<role>` of a preset's `<roles>` list.
fn parse_role(node: &XmlNode) -> Option<PresetRole> {
    let key = node.attr("key")?.to_owned();
    let text = node
        .attr("text")
        .map(str::to_owned)
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| key.clone());
    let mut types = Vec::new();
    if let Some(names) = node.attr("type") {
        for name in names.split(',') {
            if let Some(kind) = PresetKind::from_name(name)
                && !types.contains(&kind)
            {
                types.push(kind);
            }
        }
    }
    let member_expression = node.attr("member_expression").map(str::to_owned);
    let member_query = member_expression
        .as_deref()
        .and_then(|expression| SearchQuery::parse(expression).ok());
    Some(PresetRole {
        key,
        text,
        text_context: node.attr("text_context").map(str::to_owned),
        locale_texts: LocaleStrings::from_node(node, "text"),
        types,
        regexp: node.attr("regexp") == Some("true"),
        required: node.attr("requisite") == Some("required"),
        count: node.attr("count").and_then(|count| count.parse().ok()),
        member_expression,
        member_query,
    })
}

/// Matches a role pattern against a value: JOSM's `regexp` roles are regular
/// expressions applied with `String.matches`, so the whole value must match.
/// The preset files only need literals, `.` and `.*`, so no regex dependency
/// is pulled in.
///
/// The match is iterative with backtracking only at `.*`: a recursive
/// matcher explores every split of `.*` and a pattern like `.*.*.*...x`
/// against a long value takes exponential time.
fn simple_regex_matches(pattern: &str, text: &str) -> bool {
    #[derive(Clone, Copy, PartialEq)]
    enum Token {
        Literal(char),
        Any,
        Star,
    }
    let pattern: Vec<char> = pattern
        .trim_start_matches('^')
        .trim_end_matches('$')
        .chars()
        .collect();
    let mut tokens = Vec::with_capacity(pattern.len());
    let mut index = 0;
    while index < pattern.len() {
        if pattern[index] == '.' && pattern.get(index + 1) == Some(&'*') {
            tokens.push(Token::Star);
            index += 2;
        } else if pattern[index] == '.' {
            tokens.push(Token::Any);
            index += 1;
        } else {
            tokens.push(Token::Literal(pattern[index]));
            index += 1;
        }
    }
    let text: Vec<char> = text.chars().collect();
    let (mut pattern_pos, mut text_pos) = (0usize, 0usize);
    // Where the last `.*` was and how much text it has consumed so far.
    let mut star: Option<(usize, usize)> = None;
    while text_pos < text.len() {
        match tokens.get(pattern_pos) {
            Some(Token::Star) => {
                star = Some((pattern_pos, text_pos));
                pattern_pos += 1;
            }
            Some(Token::Any) => {
                pattern_pos += 1;
                text_pos += 1;
            }
            Some(Token::Literal(expected)) if *expected == text[text_pos] => {
                pattern_pos += 1;
                text_pos += 1;
            }
            _ => match star {
                Some((star_pos, star_text)) => {
                    pattern_pos = star_pos + 1;
                    text_pos = star_text + 1;
                    star = Some((star_pos, star_text + 1));
                }
                None => return false,
            },
        }
    }
    while tokens.get(pattern_pos) == Some(&Token::Star) {
        pattern_pos += 1;
    }
    pattern_pos == tokens.len()
}

/// Appends one catalog lookup, skipping empty text.
fn push_text_key(out: &mut Vec<PresetTextKey>, context: Option<&str>, text: &str, fixed: bool) {
    if text.is_empty() {
        return;
    }
    out.push(PresetTextKey {
        context: context.map(str::to_owned),
        text: text.to_owned(),
        fixed,
    });
}

/// The catalog lookups of one field, descending into a check group.
fn collect_field_text_keys(field: &PresetField, out: &mut Vec<PresetTextKey>) {
    // A field without a `text` attribute shows its key; JOSM has no label to
    // translate then, so the key is not a catalog string.
    if field.label != field.key {
        push_text_key(out, field.text_context.as_deref(), &field.label, true);
    }
    match &field.kind {
        FieldKind::Combo { .. } | FieldKind::MultiSelect { .. } => {
            // JOSM's getDisplayValue: no lookup at all for values_no_i18n,
            // then the display value, else the value, both in values_context.
            if !field.values_no_i18n {
                for entry in &field.list_entries {
                    if entry.display_value.is_empty() {
                        push_text_key(out, field.values_context.as_deref(), &entry.value, false);
                    } else {
                        push_text_key(
                            out,
                            field.values_context.as_deref(),
                            &entry.display_value,
                            false,
                        );
                    }
                }
            }
            // getShortDescription always goes through tr(), no context.
            for entry in &field.list_entries {
                push_text_key(out, None, &entry.short_description, false);
            }
        }
        FieldKind::CheckGroup { checks, .. } => {
            for check in checks {
                collect_field_text_keys(check, out);
            }
        }
        FieldKind::Label { text } | FieldKind::Optional { text } => {
            push_text_key(out, field.text_context.as_deref(), text, true);
        }
        _ => {}
    }
}

/// `<language>.<base>` attributes of one element, each split like JOSM's
/// `ComboMultiSelect.locale_*` lists. A list whose length does not match the
/// values is ignored with a warning, like JOSM's `checkListsSameLength`.
fn locale_lists(
    node: &XmlNode,
    base: &str,
    delimiter: char,
    expected: usize,
    warnings: &mut Vec<String>,
    key: &str,
) -> BTreeMap<String, Vec<String>> {
    let mut out = BTreeMap::new();
    for (name, value) in &node.attrs {
        let Some((code, attribute)) = name.split_once('.') else {
            continue;
        };
        if attribute != base || code.is_empty() {
            continue;
        }
        let list = split_escaped(delimiter, value);
        if list.len() != expected {
            warnings.push(format!(
                "field {key:?}: {name} has {} entries, values has {expected}; ignored",
                list.len()
            ));
            continue;
        }
        out.insert(code.to_owned(), list);
    }
    out
}

fn split_regions(text: Option<&str>) -> Vec<String> {
    text.map(|text| {
        text.split([',', ' ', '\t'])
            .map(str::trim)
            .filter(|part| !part.is_empty())
            .map(str::to_owned)
            .collect()
    })
    .unwrap_or_default()
}

/// JOSM `ComboMultiSelect.splitEscaped`: splits on `delimiter`, a backslash
/// escapes the next character, and a trailing empty entry is dropped.
fn split_escaped(delimiter: char, text: &str) -> Vec<String> {
    let mut result = Vec::new();
    let mut item = String::new();
    let mut escaped = false;
    for ch in text.chars() {
        if escaped {
            item.push(ch);
            escaped = false;
        } else if ch == '\\' {
            escaped = true;
        } else if ch == delimiter {
            result.push(std::mem::take(&mut item));
        } else {
            item.push(ch);
        }
    }
    if !item.is_empty() {
        result.push(item);
    }
    result
}

/// `icon_size` in px, when the element has one.
fn icon_size(node: &XmlNode) -> Option<u16> {
    node.attr("icon_size")
        .and_then(|size| size.trim().parse().ok())
}

/// A JOSM XML boolean attribute: `true`/`false`, with `default` when absent
/// (or when the value is not one of those two).
fn boolean_attr(node: &XmlNode, name: &str, default: bool) -> bool {
    match node.attr(name) {
        Some("true") => true,
        Some("false") => false,
        _ => default,
    }
}

/// A comma-separated integer list, invalid entries dropped (JOSM logs and
/// skips them).
fn split_ints(text: Option<&str>) -> Vec<i32> {
    text.map(|text| {
        text.split(',')
            .filter_map(|part| part.trim().parse::<i32>().ok())
            .collect()
    })
    .unwrap_or_default()
}

/// A comma-separated string list, empty entries dropped.
fn split_list(text: Option<&str>) -> Vec<String> {
    text.map(|text| {
        text.split(',')
            .map(str::trim)
            .filter(|part| !part.is_empty())
            .map(str::to_owned)
            .collect()
    })
    .unwrap_or_default()
}

/// The ISO 3166-1 alpha-2 codes exactly as Java's
/// `Locale.getISOCountries()` returns them (249 entries, uppercase, sorted).
pub const ISO_3166_ALPHA2: &[&str] = &[
    "AD", "AE", "AF", "AG", "AI", "AL", "AM", "AO", "AQ", "AR", "AS", "AT", "AU", "AW", "AX",
    "AZ", "BA", "BB", "BD", "BE", "BF", "BG", "BH", "BI", "BJ", "BL", "BM", "BN", "BO", "BQ",
    "BR", "BS", "BT", "BV", "BW", "BY", "BZ", "CA", "CC", "CD", "CF", "CG", "CH", "CI", "CK",
    "CL", "CM", "CN", "CO", "CR", "CU", "CV", "CW", "CX", "CY", "CZ", "DE", "DJ", "DK", "DM",
    "DO", "DZ", "EC", "EE", "EG", "EH", "ER", "ES", "ET", "FI", "FJ", "FK", "FM", "FO", "FR",
    "GA", "GB", "GD", "GE", "GF", "GG", "GH", "GI", "GL", "GM", "GN", "GP", "GQ", "GR", "GS",
    "GT", "GU", "GW", "GY", "HK", "HM", "HN", "HR", "HT", "HU", "ID", "IE", "IL", "IM", "IN",
    "IO", "IQ", "IR", "IS", "IT", "JE", "JM", "JO", "JP", "KE", "KG", "KH", "KI", "KM", "KN",
    "KP", "KR", "KW", "KY", "KZ", "LA", "LB", "LC", "LI", "LK", "LR", "LS", "LT", "LU", "LV",
    "LY", "MA", "MC", "MD", "ME", "MF", "MG", "MH", "MK", "ML", "MM", "MN", "MO", "MP", "MQ",
    "MR", "MS", "MT", "MU", "MV", "MW", "MX", "MY", "MZ", "NA", "NC", "NE", "NF", "NG", "NI",
    "NL", "NO", "NP", "NR", "NU", "NZ", "OM", "PA", "PE", "PF", "PG", "PH", "PK", "PL", "PM",
    "PN", "PR", "PS", "PT", "PW", "PY", "QA", "RE", "RO", "RS", "RU", "RW", "SA", "SB", "SC",
    "SD", "SE", "SG", "SH", "SI", "SJ", "SK", "SL", "SM", "SN", "SO", "SR", "SS", "ST", "SV",
    "SX", "SY", "SZ", "TC", "TD", "TF", "TG", "TH", "TJ", "TK", "TL", "TM", "TN", "TO", "TR",
    "TT", "TV", "TW", "TZ", "UA", "UG", "UM", "US", "UY", "UZ", "VA", "VC", "VE", "VG", "VI",
    "VN", "VU", "WF", "WS", "YE", "YT", "ZA", "ZM", "ZW",
];

/// The values of a JOSM `values_from` Java call. Only the calls the vendored
/// catalogue uses are known; anything else is reported by the caller and the
/// `values` attribute is used instead.
fn values_from(source: &str) -> Option<Vec<String>> {
    match source {
        "java.util.Locale#getISOCountries" => {
            Some(ISO_3166_ALPHA2.iter().map(|code| (*code).to_owned()).collect())
        }
        _ => None,
    }
}

/// JOSM's `AlphanumComparator.ASCII_SORT_ORDER`: the collation rank of every
/// printable ASCII character.
const ASCII_SORT_ORDER: &str = " \r\t\n\u{c}-_,;:!?/.`^~'\"()[]{}@$*\\&#%+<=>|0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";

/// JOSM's `AlphanumComparator.compareString`: compare ASCII text by the
/// default collator rank, ignoring control characters.
fn ascii_text_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let rank = |c: char| {
        ASCII_SORT_ORDER
            .find(c.to_ascii_lowercase())
            .map_or(0, |index| index + 1)
    };
    let (mut i, mut j) = (0, 0);
    while i < a.len() && j < b.len() {
        while i + 1 < a.len() && (a[i] as u32) <= 32 {
            i += 1;
        }
        while j + 1 < b.len() && (b[j] as u32) <= 32 {
            j += 1;
        }
        if i >= a.len() || j >= b.len() {
            break;
        }
        let (left, right) = (rank(a[i]), rank(b[j]));
        if left != right {
            return left.cmp(&right);
        }
        i += 1;
        j += 1;
    }
    a.len().cmp(&b.len())
}

/// A natural (alphanumeric) comparison like JOSM's `AlphanumComparator`:
/// digit runs compare numerically, text runs by the ASCII collation order.
pub fn alphanum_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    #[derive(PartialEq)]
    enum Chunk<'a> {
        Text(&'a str),
        Number(&'a str),
    }
    fn chunks(text: &str) -> Vec<Chunk<'_>> {
        let bytes = text.as_bytes();
        let mut result = Vec::new();
        let mut start = 0;
        while start < bytes.len() {
            let digit = bytes[start].is_ascii_digit();
            let mut end = start + 1;
            while end < bytes.len() && bytes[end].is_ascii_digit() == digit {
                end += 1;
            }
            let chunk = &text[start..end];
            result.push(if digit {
                Chunk::Number(chunk)
            } else {
                Chunk::Text(chunk)
            });
            start = end;
        }
        result
    }
    let a_chunks = chunks(a);
    let b_chunks = chunks(b);
    for (left, right) in a_chunks.iter().zip(&b_chunks) {
        let ordering = match (left, right) {
            // A longer digit run is a bigger number; equal lengths compare
            // digit by digit (leading zeros count, like the Java code).
            (Chunk::Number(left), Chunk::Number(right)) => {
                left.len().cmp(&right.len()).then_with(|| left.cmp(right))
            }
            (Chunk::Text(left), Chunk::Text(right)) => ascii_text_cmp(left, right),
            (Chunk::Number(_), Chunk::Text(_)) => Ordering::Less,
            (Chunk::Text(_), Chunk::Number(_)) => Ordering::Greater,
        };
        if ordering != Ordering::Equal {
            return ordering;
        }
    }
    a.len().cmp(&b.len())
}

/// Every `<list_entry>` of a combo/multiselect, expanding `<reference>`s in
/// document order. JOSM collects list entries globally and attaches them to
/// the next combo, so a chunk of entries referenced inside the field belongs
/// to it.
fn collect_list_entries(
    node: &XmlNode,
    chunks: &HashMap<String, XmlNode>,
    depth: usize,
    order: &mut usize,
    out: &mut Vec<PresetListEntry>,
) {
    if depth > 16 {
        return;
    }
    for child in &node.children {
        match child.name.as_str() {
            "list_entry" => {
                let value = child.attr("value").unwrap_or("").to_owned();
                out.push(PresetListEntry {
                    display_value: child.attr("display_value").unwrap_or(&value).to_owned(),
                    short_description: child.attr("short_description").unwrap_or("").to_owned(),
                    icon: child.attr("icon").map(str::to_owned),
                    icon_size: icon_size(child).unwrap_or(0),
                    regions: split_regions(child.attr("regions")),
                    exclude_regions: child.attr("exclude_regions") == Some("true"),
                    regions_declared: child.attr("regions").is_some(),
                    locale_display_values: LocaleStrings::from_node(child, "display_value"),
                    locale_short_descriptions: LocaleStrings::from_node(child, "short_description"),
                    document_order: *order,
                    value,
                });
                *order += 1;
            }
            "reference" => {
                if let Some(reference) = child.attr("ref")
                    && let Some(chunk) = chunks.get(reference)
                {
                    collect_list_entries(chunk, chunks, depth + 1, order, out);
                }
            }
            _ => {}
        }
    }
}

fn parse_field(
    node: &XmlNode,
    chunks: &HashMap<String, XmlNode>,
    warnings: &mut Vec<String>,
) -> Option<PresetField> {
    let key = node.attr("key")?.to_owned();
    let label = node
        .attr("text")
        .map(str::to_owned)
        .unwrap_or_else(|| key.clone());
    // JOSM splits the value lists with the field delimiter: ',' for a combo,
    // ';' for a multiselect, overridable with the delimiter attribute.
    let delimiter = node.attr("delimiter").unwrap_or(if node.name == "multiselect" {
        ";"
    } else {
        ","
    });
    let delimiter_char = delimiter.chars().next().unwrap_or(',');
    let values_no_i18n = boolean_attr(node, "values_no_i18n", false);
    // `<list_entry>` children are the full form; when any is present JOSM
    // ignores the values/display_values attributes.
    let mut entries: Vec<PresetListEntry> = Vec::new();
    let mut order = 0usize;
    collect_list_entries(node, chunks, 0, &mut order, &mut entries);
    // JOSM builds the attribute-based entries only from the values list; the
    // locale_display_values/short_descriptions overrides are positional to it.
    let entries_from_values = entries.is_empty();
    if entries.is_empty() {
        let value_list = match node.attr("values_from") {
            Some(source) => match values_from(source) {
                Some(values) => values,
                None => {
                    warnings.push(format!(
                        "unknown values_from {source:?} on field {key:?}; using <values>"
                    ));
                    node.attr("values")
                        .map(|values| split_escaped(delimiter_char, values))
                        .unwrap_or_default()
                }
            },
            None => node
                .attr("values")
                .map(|values| split_escaped(delimiter_char, values))
                .unwrap_or_default(),
        };
        let display_list: Vec<String> = node
            .attr("display_values")
            .map(|text| split_escaped(delimiter_char, text))
            .unwrap_or_default();
        let short_list: Vec<String> = node
            .attr("short_descriptions")
            .map(|text| split_escaped(delimiter_char, text))
            .unwrap_or_default();
        for (index, value) in value_list.into_iter().enumerate() {
            entries.push(PresetListEntry {
                display_value: display_list.get(index).cloned().unwrap_or_default(),
                short_description: short_list.get(index).cloned().unwrap_or_default(),
                document_order: index,
                value,
                ..PresetListEntry::default()
            });
        }
    }
    // `<language>.display_values` / `<language>.short_descriptions` are
    // positional overrides of the entry lists (JOSM's
    // ComboMultiSelect.locale_display_values).
    let locale_display_lists = if values_no_i18n {
        BTreeMap::new()
    } else {
        locale_lists(
            node,
            "display_values",
            delimiter_char,
            entries.len(),
            warnings,
            &key,
        )
    };
    let locale_short_lists = locale_lists(
        node,
        "short_descriptions",
        delimiter_char,
        entries.len(),
        warnings,
        &key,
    );
    for entry in &mut entries {
        if entries_from_values {
            for (code, list) in &locale_display_lists {
                if let Some(text) = list.get(entry.document_order) {
                    entry.locale_display_values.insert(code, text);
                }
            }
        }
        for (code, list) in &locale_short_lists {
            if entries_from_values && let Some(text) = list.get(entry.document_order) {
                entry.locale_short_descriptions.insert(code, text);
            }
        }
    }
    let values_sort = boolean_attr(node, "values_sort", true);
    if values_sort {
        // JOSM sorts by the display value (the raw value for
        // values_no_i18n) before the combo/multiselect model drops
        // duplicates.
        let label = |entry: &PresetListEntry| {
            if values_no_i18n {
                entry.value.clone()
            } else {
                entry.label().to_owned()
            }
        };
        entries.sort_by(|a, b| alphanum_cmp(&label(a), &label(b)));
    }
    // JOSM's combo/multiselect models keep the first entry of a value.
    let mut seen = std::collections::HashSet::new();
    entries.retain(|entry| seen.insert(entry.value.clone()));
    let values: Vec<String> = entries.iter().map(|entry| entry.value.clone()).collect();
    let display_values: Vec<String> =
        entries.iter().map(|entry| entry.display_value.clone()).collect();
    let default = node.attr("default").map(str::to_owned);
    let (kind, default_mode) = match node.name.as_str() {
        "combo" => (
            FieldKind::Combo {
                values,
                display_values,
                editable: boolean_attr(node, "editable", true),
                default,
            },
            MatchMode::None,
        ),
        "multiselect" => (
            FieldKind::MultiSelect {
                values,
                display_values,
                delimiter: delimiter.to_owned(),
                default,
            },
            MatchMode::None,
        ),
        "check" => (
            FieldKind::Check {
                value_on: node.attr("value_on").unwrap_or("yes").to_owned(),
                value_off: node.attr("value_off").unwrap_or("no").to_owned(),
                default: match node.attr("default") {
                    Some("on") | Some("true") | Some("yes") => Some(true),
                    Some("off") | Some("false") | Some("no") => Some(false),
                    _ => None,
                },
                disable_off: boolean_attr(node, "disable_off", false),
            },
            MatchMode::None,
        ),
        _ => (FieldKind::Text { default }, MatchMode::None),
    };
    Some(PresetField {
        key: key.clone(),
        label,
        kind,
        match_mode: MatchMode::parse(node.attr("match").unwrap_or(""), default_mode),
        regions: split_regions(node.attr("regions")),
        exclude_regions: node.attr("exclude_regions") == Some("true"),
        regions_declared: node.attr("regions").is_some(),
        list_entries: entries,
        text_context: node.attr("text_context").map(str::to_owned),
        locale_texts: LocaleStrings::from_node(node, "text"),
        icon: node.attr("icon").map(str::to_owned),
        icon_size: icon_size(node).unwrap_or(16),
        multiline: boolean_attr(node, "multiline", false),
        length: node
            .attr("length")
            .and_then(|length| length.trim().parse().ok())
            .unwrap_or(0),
        delete_if_empty: boolean_attr(node, "delete_if_empty", false),
        use_last_as_default: UseLastAsDefault::parse(
            node.attr("use_last_as_default").unwrap_or("false"),
        ),
        auto_increment: split_ints(node.attr("auto_increment")),
        alternative_autocomplete_keys: split_list(node.attr("alternative_autocomplete_keys")),
        values_from: node.attr("values_from").map(str::to_owned),
        values_sort,
        values_searchable: boolean_attr(node, "values_searchable", false),
        values_context: node.attr("values_context").map(str::to_owned),
        values_no_i18n,
        rows: node
            .attr("rows")
            .and_then(|rows| rows.trim().parse().ok())
            .unwrap_or(0),
        normalize: boolean_attr(node, "normalize", true),
        value_template: match node.attr("value_template") {
            Some(pattern) => match ValueTemplate::parse(pattern) {
                Ok(template) => Some(template),
                Err(error) => {
                    warnings.push(format!(
                        "field {key:?}: invalid value_template {pattern:?}: {error}"
                    ));
                    None
                }
            },
            None => None,
        },
    })
}

/// The directory the editor reads user presets from: `ROSM_PRESETS_DIR` when
/// set, otherwise `~/.config/rosm/presets`.
pub fn presets_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("ROSM_PRESETS_DIR") {
        return PathBuf::from(dir);
    }
    std::env::var_os("HOME")
        .map(|home| PathBuf::from(home).join(".config").join("rosm").join("presets"))
        .unwrap_or_else(|| PathBuf::from(".config/rosm/presets"))
}

/// The paths the editor reads user presets from, in order.
///
/// `ROSM_PRESETS` (a `:`-separated list of files or directories) wins for
/// compatibility; otherwise the preset directory ([`presets_dir`], always
/// returned even when it does not exist yet so Preferences can show and open
/// it) plus the JOSM preset directory when that exists.
pub fn installed_preset_paths() -> Vec<PathBuf> {
    installed_preset_paths_from(
        std::env::var_os("ROSM_PRESETS_DIR").as_deref(),
        std::env::var_os("ROSM_PRESETS").as_deref(),
        std::env::var_os("HOME").as_deref(),
    )
}

/// The pure form of [`installed_preset_paths`], for tests.
pub fn installed_preset_paths_from(
    presets_dir: Option<&std::ffi::OsStr>,
    presets: Option<&std::ffi::OsStr>,
    home: Option<&std::ffi::OsStr>,
) -> Vec<PathBuf> {
    if let Some(value) = presets {
        return std::env::split_paths(value).collect();
    }
    let mut paths = Vec::new();
    if let Some(dir) = presets_dir {
        paths.push(PathBuf::from(dir));
    } else if let Some(home) = home {
        paths.push(PathBuf::from(home).join(".config").join("rosm").join("presets"));
    } else {
        paths.push(PathBuf::from(".config/rosm/presets"));
    }
    if let Some(home) = home {
        let josm = PathBuf::from(home).join(".josm").join("presets");
        if josm.exists() {
            paths.push(josm);
        }
    }
    paths.dedup();
    paths
}

/// The full JOSM tagging-preset catalogue, vendored from
/// `rust/resources/data/defaultpresets.xml`. Regenerate it by replacing that
/// file with the upstream JOSM `resources/data/defaultpresets.xml` and
/// rebuilding.
pub const FULL_PRESETS_XML: &str = include_str!("../../resources/data/defaultpresets.xml");

/// The embedded fallback catalog: the built-in presets (mirroring
/// `preset::PRESETS`) plus a few form fields, a check and a chunk reference so
/// the XML engine is exercised without any file installed.
pub const BUILTIN_PRESETS_XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<presets xmlns="http://josm.openstreetmap.de/tagging-preset-1.0">
  <chunk id="address">
    <text key="addr:housenumber" text="House number" />
    <text key="addr:street" text="Street" />
    <text key="addr:postcode" text="Postcode" />
  </chunk>
  <group name="Highway">
    <item name="Residential" type="way,closedway">
      <key key="highway" value="residential" />
      <combo key="surface" text="Surface" values="asphalt,concrete,paving_stones,unpaved,gravel" />
      <combo key="lanes" text="Lanes" values="1,2,3,4" />
      <check key="oneway" text="Oneway" />
    </item>
    <item name="Service" type="way,closedway"><key key="highway" value="service" /></item>
    <item name="Footway" type="way,closedway">
      <key key="highway" value="footway" />
      <combo key="surface" text="Surface" values="asphalt,concrete,paving_stones,unpaved,gravel" />
    </item>
    <item name="Path" type="way,closedway"><key key="highway" value="path" /></item>
    <item name="Track" type="way,closedway"><key key="highway" value="track" /></item>
    <item name="Primary" type="way,closedway"><key key="highway" value="primary" /></item>
    <item name="Pedestrian" type="way,closedway"><key key="highway" value="pedestrian" /></item>
    <item name="Steps" type="way,closedway"><key key="highway" value="steps" /></item>
  </group>
  <group name="Building">
    <item name="Yes" type="node,way,closedway,relation"><key key="building" value="yes" /></item>
    <item name="House" type="node,way,closedway"><key key="building" value="house" /></item>
    <item name="Garage" type="node,way,closedway"><key key="building" value="garage" /></item>
  </group>
  <group name="Amenity">
    <item name="Bench" type="node,way,closedway"><key key="amenity" value="bench" /></item>
    <item name="Restaurant" type="node,way,closedway"><key key="amenity" value="restaurant" /></item>
    <item name="Parking" type="node,way,closedway"><key key="amenity" value="parking" /></item>
    <item name="Cafe" type="node,way,closedway"><key key="amenity" value="cafe" /></item>
    <item name="School" type="node,way,closedway"><key key="amenity" value="school" /></item>
  </group>
  <group name="Natural">
    <item name="Tree" type="node,way,closedway"><key key="natural" value="tree" /></item>
    <item name="Water" type="node,way,closedway"><key key="natural" value="water" /></item>
    <item name="Wood" type="node,way,closedway"><key key="natural" value="wood" /></item>
  </group>
  <group name="Landuse">
    <item name="Residential" type="way,closedway"><key key="landuse" value="residential" /></item>
    <item name="Grass" type="way,closedway"><key key="landuse" value="grass" /></item>
    <item name="Farmland" type="way,closedway"><key key="landuse" value="farmland" /></item>
  </group>
  <group name="Railway">
    <item name="Rail" type="way"><key key="railway" value="rail" /></item>
  </group>
  <group name="Waterway">
    <item name="River" type="way"><key key="waterway" value="river" /></item>
    <item name="Stream" type="way"><key key="waterway" value="stream" /></item>
  </group>
  <group name="Barrier">
    <item name="Hedge" type="way,closedway"><key key="barrier" value="hedge" /></item>
    <item name="Fence" type="way,closedway"><key key="barrier" value="fence" /></item>
  </group>
  <group name="Shop">
    <item name="Supermarket" type="node,way,closedway"><key key="shop" value="supermarket" /></item>
    <item name="Bakery" type="node,way,closedway"><key key="shop" value="bakery" /></item>
  </group>
  <group name="Address">
    <item name="House number" type="node,way,closedway">
      <reference ref="address" />
    </item>
  </group>
</presets>
"#;

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"<?xml version="1.0"?>
<presets xmlns="http://josm.openstreetmap.de/tagging-preset-1.0">
  <chunk id="common">
    <combo key="surface" text="Surface" values="asphalt,gravel" />
    <check key="bridge" text="Bridge" />
  </chunk>
  <group name="Roads">
    <group name="Minor">
      <item name="Residential" type="way,closedway">
        <key key="highway" value="residential" />
        <reference ref="common" />
        <text key="name" text="Name" />
      </item>
      <item name="Footway" type="way">
        <key key="highway" value="footway" />
      </item>
    </group>
  </group>
  <item name="Bench" type="node">
    <key key="amenity" value="bench" />
  </item>
</presets>"#;

    fn tags(pairs: &[(&str, &str)]) -> Tags {
        let mut tags = Tags::new();
        for (key, value) in pairs {
            tags.put(*key, *value);
        }
        tags
    }

    #[test]
    fn parses_groups_items_fields_and_chunks() {
        let catalog = PresetCatalog::parse(SAMPLE);
        assert!(catalog.warnings.is_empty(), "{:?}", catalog.warnings);
        assert_eq!(catalog.items.len(), 3);
        let residential = &catalog.items[0];
        assert_eq!(residential.name, "Residential");
        assert_eq!(residential.group, "Roads / Minor");
        assert_eq!(
            residential.types,
            vec![PresetKind::Way, PresetKind::ClosedWay]
        );
        assert_eq!(
            residential.fixed_tags,
            vec![("highway".to_owned(), "residential".to_owned())]
        );
        // The chunk's fields were expanded in place.
        let keys: Vec<&str> = residential
            .fields
            .iter()
            .map(|field| field.key.as_str())
            .collect();
        assert_eq!(keys, vec!["surface", "bridge", "name"]);
        assert_eq!(residential.label(), "Residential (Roads / Minor)");
    }

    #[test]
    fn nested_references_expand() {
        let catalog = PresetCatalog::parse(
            r#"<presets>
              <chunk id="a"><text key="a" /></chunk>
              <chunk id="b"><reference ref="a"/><text key="b" /></chunk>
              <item name="X" type="node"><reference ref="b"/></item>
            </presets>"#,
        );
        let keys: Vec<&str> = catalog.items[0]
            .fields
            .iter()
            .map(|f| f.key.as_str())
            .collect();
        assert_eq!(keys, vec!["a", "b"]);
    }

    #[test]
    fn unknown_reference_is_a_warning_not_a_failure() {
        let catalog = PresetCatalog::parse(
            r#"<presets><item name="X" type="node"><reference ref="missing"/></item></presets>"#,
        );
        assert_eq!(catalog.items.len(), 1);
        assert!(catalog.warnings[0].contains("missing"));
    }

    #[test]
    fn matching_follows_josms_condition_rules() {
        let catalog = PresetCatalog::parse(SAMPLE);
        let residential = &catalog.items[0];
        // A fixed key is a required key/value match.
        assert!(residential.matches(&tags(&[("highway", "residential")]), PresetKind::Way));
        assert!(!residential.matches(&tags(&[("highway", "service")]), PresetKind::ClosedWay));
        // The type list must contain the primitive's type.
        assert!(!residential.matches(&tags(&[("highway", "residential")]), PresetKind::Node));
        // A combo is neutral: it neither matches on its own nor vetoes.
        let footway = &catalog.items[1];
        assert!(!footway.matches(&tags(&[]), PresetKind::Way));
        assert!(footway.matches(
            &tags(&[("highway", "footway"), ("surface", "gravel")]),
            PresetKind::Way
        ));
        assert!(!footway.matches(&tags(&[("highway", "footway")]), PresetKind::ClosedWay));
    }

    #[test]
    fn matching_is_ranked_by_specificity() {
        let catalog = PresetCatalog::parse(
            r#"<presets>
              <item name="Broad" type="node"><key key="amenity" value="cafe"/></item>
              <item name="Narrow" type="node"><key key="amenity" value="cafe"/><key key="cuisine" value="pizza"/></item>
            </presets>"#,
        );
        let found = catalog.matching(
            &tags(&[("amenity", "cafe"), ("cuisine", "pizza")]),
            PresetKind::Node,
        );
        assert_eq!(found[0].name, "Narrow");
        assert_eq!(found[1].name, "Broad");
    }

    #[test]
    fn match_attribute_overrides_the_default() {
        let catalog = PresetCatalog::parse(
            r#"<presets><item name="X" type="node">
                 <combo key="surface" match="key!" />
               </item></presets>"#,
        );
        let item = &catalog.items[0];
        assert!(!item.matches(&tags(&[]), PresetKind::Node));
        // A neutral-only item never matches.
        let neutral = PresetCatalog::parse(
            r#"<presets><item name="X" type="node"><combo key="surface"/></item></presets>"#,
        );
        assert!(!neutral.items[0].matches(&tags(&[("surface", "gravel")]), PresetKind::Node));
    }

    #[test]
    fn relation_roles_are_parsed_with_their_attributes() {
        let catalog = PresetCatalog::parse(
            r#"<presets><item name="Street" type="relation">
                 <key key="type" value="street"/>
                 <roles>
                   <role key="street" text="Street" type="way" requisite="required" count="1"/>
                   <role key="house" text="House" type="node,way"/>
                   <role key=".*" text="Anything" regexp="true"
                         member_expression="type:node"/>
                 </roles>
               </item></presets>"#,
        );
        assert!(catalog.warnings.is_empty(), "{:?}", catalog.warnings);
        let item = &catalog.items[0];
        assert_eq!(item.roles.len(), 3);
        assert_eq!(item.roles[0].key, "street");
        assert_eq!(item.roles[0].text, "Street");
        assert_eq!(item.roles[0].types, vec![PresetKind::Way]);
        assert!(item.roles[0].required);
        assert_eq!(item.roles[0].count, Some(1));
        assert_eq!(item.roles[1].types, vec![PresetKind::Node, PresetKind::Way]);
        assert!(!item.roles[1].required);
        assert_eq!(item.roles[1].label(), "House (house)");
        assert!(item.roles[2].regexp);
        assert_eq!(
            item.roles[2].member_expression.as_deref(),
            Some("type:node")
        );
        assert!(item.roles[2].is_role("anything"));
        assert!(item.roles[0].is_role("street"));
        assert!(!item.roles[0].is_role("houses"));
    }

    #[test]
    fn relation_roles_come_from_the_matching_preset_only() {
        let catalog = PresetCatalog::parse(
            r#"<presets>
              <item name="Street" type="relation">
                <key key="type" value="street"/>
                <roles><role key="street" text="Street"/></roles>
              </item>
              <item name="Public transport" type="relation">
                <key key="type" value="route"/>
                <roles><role key="stop" text="Stop"/><role key="platform" text="Platform"/></roles>
              </item>
              <item name="Boundary" type="relation">
                <key key="type" value="boundary"/>
                <roles><role key="outer" text="Outer"/><role key="street" text="Street"/></roles>
              </item>
            </presets>"#,
        );
        let street = catalog.relation_roles(&tags(&[("type", "street")]));
        assert_eq!(street.len(), 1);
        assert_eq!(street[0].key, "street");
        let route = catalog.relation_roles(&tags(&[("type", "route")]));
        assert_eq!(
            route
                .iter()
                .map(|role| role.key.as_str())
                .collect::<Vec<_>>(),
            vec!["stop", "platform"]
        );
        // A role already supplied by a more specific preset is not repeated.
        let boundary = catalog.relation_roles(&tags(&[("type", "boundary")]));
        assert_eq!(
            boundary
                .iter()
                .map(|role| role.key.as_str())
                .collect::<Vec<_>>(),
            vec!["outer", "street"]
        );
        assert!(
            catalog
                .relation_roles(&tags(&[("type", "unknown")]))
                .is_empty()
        );
        assert!(
            catalog
                .relation_roles(&tags(&[("amenity", "cafe")]))
                .is_empty()
        );
    }

    #[test]
    fn role_regexps_support_the_common_patterns() {
        // Like Java's String.matches, the whole value must match.
        assert!(simple_regex_matches("street", "street"));
        assert!(!simple_regex_matches("street", "streets"));
        assert!(simple_regex_matches("stre.*", "street"));
        assert!(simple_regex_matches("^street$", "street"));
        assert!(!simple_regex_matches("^street$", "street side"));
        assert!(!simple_regex_matches("^street", "street side"));
        assert!(!simple_regex_matches("side$", "street side"));
        assert!(simple_regex_matches(".*side", "street side"));
        assert!(simple_regex_matches("a.c", "abc"));
        assert!(!simple_regex_matches("a.c", "abbc"));
    }

    #[test]
    fn search_covers_names_groups_tags_and_field_values() {
        let catalog = PresetCatalog::parse(SAMPLE);
        assert_eq!(catalog.search("residential").len(), 1);
        assert_eq!(catalog.search("Roads").len(), 2);
        assert_eq!(catalog.search("highway=footway").len(), 1);
        assert_eq!(
            catalog.search("gravel").len(),
            0,
            "a combo value is only searchable with values_searchable"
        );
        assert_eq!(catalog.search("").len(), 3);
        assert!(catalog.search("no such preset").is_empty());
    }

    #[test]
    fn applying_writes_fixed_tags_and_field_values() {
        let catalog = PresetCatalog::parse(SAMPLE);
        let residential = &catalog.items[0];
        let mut values = HashMap::new();
        values.insert("surface".to_owned(), "asphalt".to_owned());
        values.insert("bridge".to_owned(), "yes".to_owned());
        values.insert("name".to_owned(), "Main Street".to_owned());
        let mut target = tags(&[("highway", "service")]);
        residential.apply(&mut target, &values);
        assert_eq!(target.get("highway"), Some("residential"));
        assert_eq!(target.get("surface"), Some("asphalt"));
        assert_eq!(target.get("bridge"), Some("yes"));
        assert_eq!(target.get("name"), Some("Main Street"));
    }

    #[test]
    fn a_check_writes_its_on_or_off_value_and_unset_removes() {
        // JOSM's QuadStateCheckBox: selected writes value_on, not selected
        // writes value_off, unset removes the key.
        let catalog = PresetCatalog::parse(SAMPLE);
        let mut target = tags(&[("highway", "residential"), ("bridge", "yes")]);
        let values: HashMap<String, String> =
            [("bridge".to_owned(), "no".to_owned())].into_iter().collect();
        catalog.items[0].apply(&mut target, &values);
        assert_eq!(target.get("bridge"), Some("no"));
        let values: HashMap<String, String> =
            [("bridge".to_owned(), String::new())].into_iter().collect();
        catalog.items[0].apply(&mut target, &values);
        assert_eq!(target.get("bridge"), None);
    }

    #[test]
    fn initial_values_come_from_the_data_then_defaults() {
        let catalog = PresetCatalog::parse(
            r#"<presets><item name="X" type="node">
                 <combo key="surface" default="asphalt" values="asphalt,gravel" />
                 <text key="name" />
                 <check key="bridge" default="on" />
               </item></presets>"#,
        );
        // A tagged primitive keeps its own values and gets no defaults
        // (JOSM only fills defaults for untagged primitives unless the
        // fill-default preference is on).
        let values = catalog.items[0].initial_values(Some(&tags(&[("name", "Main")])));
        assert_eq!(values["surface"], "");
        assert_eq!(values["name"], "Main");
        assert_eq!(values["bridge"], "");
        let empty = catalog.items[0].initial_values(None);
        assert_eq!(empty["surface"], "asphalt");
        assert_eq!(empty["name"], "");
        assert_eq!(empty["bridge"], "yes");
    }

    #[test]
    fn last_values_and_auto_increment_prefill_like_josm() {
        let catalog = PresetCatalog::parse(
            r#"<presets><item name="X" type="node">
                 <combo key="surface" use_last_as_default="true" values="asphalt,gravel" />
                 <text key="addr:street" use_last_as_default="force" />
                 <text key="level" auto_increment="-1,+1" />
               </item></presets>"#,
        );
        let item = &catalog.items[0];
        let mut last = HashMap::new();
        last.insert("surface".to_owned(), "gravel".to_owned());
        last.insert("addr:street".to_owned(), "Main".to_owned());
        last.insert("level".to_owned(), "3".to_owned());
        // Untagged primitive: the last value wins over the default.
        let values = item.initial_values_with(None, &last, false, false, 0);
        assert_eq!(values["surface"], "gravel");
        assert_eq!(values["addr:street"], "Main");
        // Already tagged: only "force" is used.
        let tagged = tags(&[("name", "x")]);
        let values = item.initial_values_with(Some(&tagged), &last, false, false, 0);
        assert_eq!(values["surface"], "");
        assert_eq!(values["addr:street"], "Main");
        // A preset that already matched the selection does not reuse them.
        let values = item.initial_values_with(None, &last, true, false, 0);
        assert_eq!(values["surface"], "");
        assert_eq!(values["addr:street"], "");
        // The selected auto-increment step adds to the remembered number.
        let values = item.initial_values_with(None, &last, false, false, 1);
        assert_eq!(values["level"], "4");
        let values = item.initial_values_with(None, &last, false, false, -1);
        assert_eq!(values["level"], "2");
        // A non-numeric last value cannot be incremented.
        last.insert("level".to_owned(), "ground".to_owned());
        let values = item.initial_values_with(None, &last, false, false, 1);
        assert_eq!(values["level"], "");
    }

    #[test]
    fn match_expression_filters_the_three_real_presets() {
        let catalog = PresetCatalog::embedded();
        let item = |name: &str| {
            catalog
                .items
                .iter()
                .find(|item| item.name == name)
                .unwrap_or_else(|| panic!("{name} preset"))
        };
        // Power Plant: power=plant with a plant:source not listed.
        let plant = item("Power Plant");
        assert!(plant.match_query.is_some(), "{:?}", plant.match_expression);
        assert!(plant.matches_tags(&tags(&[("power", "plant")])));
        // The expression excludes every listed source, wind and solar alike.
        assert!(!plant.matches_tags(&tags(&[("power", "plant"), ("plant:source", "wind")])));
        assert!(!plant.matches_tags(&tags(&[("power", "plant"), ("plant:source", "solar")])));
        // An unlisted source is not excluded.
        assert!(plant.matches_tags(&tags(&[("power", "plant"), ("plant:source", "horse")])));
        assert!(!plant.matches_tags(&tags(&[("power", "generator")])));
        // Power Generator: the same for generator:source.
        let generator = item("Power Generator");
        assert!(generator.match_query.is_some());
        assert!(!generator.matches_tags(&tags(&[
            ("power", "generator"),
            ("generator:source", "wind")
        ])));
        assert!(generator.matches_tags(&tags(&[
            ("power", "generator"),
            ("generator:source", "horse")
        ])));
        // Route Network: every route network except a node network.
        let network = item("Route Network");
        assert!(network.match_query.is_some());
        assert!(network.matches_tags(&tags(&[("type", "network")])));
        assert!(!network.matches_tags(&tags(&[
            ("type", "network"),
            ("network:type", "node_network")
        ])));
    }

    #[test]
    fn match_expression_and_key_conditions_must_both_pass() {
        let catalog = PresetCatalog::parse(
            r#"<presets><item name="X" type="node" match_expression="power=plant -&quot;plant:source&quot;=solar">
                 <key key="power" value="plant" />
               </item></presets>"#,
        );
        assert!(catalog.warnings.is_empty(), "{:?}", catalog.warnings);
        let item = &catalog.items[0];
        assert!(item.matches(&tags(&[("power", "plant")]), PresetKind::Node));
        assert!(!item.matches(
            &tags(&[("power", "plant"), ("plant:source", "solar")]),
            PresetKind::Node
        ));
        // The key condition still vetoes a tag map the expression accepts.
        assert!(!item.matches(
            &tags(&[("power", "generator"), ("plant:source", "wind")]),
            PresetKind::Node
        ));
        // A broken expression is a warning, not a parse failure.
        let catalog = PresetCatalog::parse(
            r#"<presets><item name="X" match_expression="(unclosed"><key key="a" value="b"/></item></presets>"#,
        );
        assert_eq!(catalog.items.len(), 1);
        assert!(catalog.items[0].match_query.is_none());
        assert!(catalog.warnings.iter().any(|warning| warning.contains("match_expression")));
    }

    /// Every field, descending into check groups.
    fn walk_fields<'a>(fields: &'a [PresetField], out: &mut Vec<&'a PresetField>) {
        for field in fields {
            out.push(field);
            if let FieldKind::CheckGroup { checks, .. } = &field.kind {
                walk_fields(checks, out);
            }
        }
    }

    #[test]
    fn optional_is_a_heading_and_keeps_its_fields() {
        let catalog = PresetCatalog::parse(
            r#"<presets><item name="X" type="node">
                 <optional><text key="a" /></optional>
                 <optional text="More" text_context="ctx"><check key="b" /></optional>
               </item></presets>"#,
        );
        assert!(catalog.warnings.is_empty(), "{:?}", catalog.warnings);
        let item = &catalog.items[0];
        assert_eq!(item.fields.len(), 4);
        assert!(matches!(
            &item.fields[0].kind,
            FieldKind::Optional { text } if text == "Optional Attributes:"
        ));
        assert_eq!(item.fields[1].key, "a");
        assert!(matches!(
            &item.fields[2].kind,
            FieldKind::Optional { text } if text == "More"
        ));
        assert_eq!(item.fields[2].text_context.as_deref(), Some("ctx"));
        assert_eq!(item.fields[3].key, "b");
    }

    #[test]
    fn checkgroup_keeps_its_checks_and_matches_any_of_them() {
        let catalog = PresetCatalog::parse(
            r#"<presets><item name="X" type="node">
                 <checkgroup columns="3">
                   <check key="a" match="key" />
                   <check key="b" match="key" />
                 </checkgroup>
               </item></presets>"#,
        );
        assert!(catalog.warnings.is_empty(), "{:?}", catalog.warnings);
        let item = &catalog.items[0];
        let FieldKind::CheckGroup { columns, checks } = &item.fields[0].kind else {
            panic!("check group expected: {:?}", item.fields[0].kind);
        };
        assert_eq!(*columns, 3);
        assert_eq!(checks.len(), 2);
        // Any check matches, and a check's own negative result is ignored.
        assert!(item.matches_tags(&tags(&[("a", "yes")])));
        assert!(item.matches_tags(&tags(&[("b", "yes")])));
        assert!(!item.matches_tags(&tags(&[("c", "yes")])));
        // Applying descends into the group.
        let mut target = Tags::new();
        let values: HashMap<String, String> = [
            ("a".to_owned(), "yes".to_owned()),
            ("b".to_owned(), "no".to_owned()),
        ]
        .into_iter()
        .collect();
        item.apply(&mut target, &values);
        assert_eq!(target.get("a"), Some("yes"));
        assert_eq!(target.get("b"), Some("no"));
        // The group's checks are form fields and tag keys too.
        assert_eq!(item.tag_summary(), "a=, b=");
    }

    #[test]
    fn text_and_check_attributes_are_read() {
        let catalog = PresetCatalog::parse(
            r#"<presets><item name="X" type="node">
                 <text key="a" length="12" multiline="true" default="d"
                       alternative_autocomplete_keys="name,operator" auto_increment="-2,-1,+1,+2"
                       use_last_as_default="force" text_context="ctx" regions="DE,AT" />
                 <check key="b" disable_off="true" icon="presets/b.svg" match="key"
                        delete_if_empty="true" regions="DE" />
                 <check key="c" default="off" />
                 <label text="L" icon="presets/l.svg" icon_size="24" />
               </item></presets>"#,
        );
        assert!(catalog.warnings.is_empty(), "{:?}", catalog.warnings);
        let item = &catalog.items[0];
        assert_eq!(item.fields[0].length, 12);
        assert!(item.fields[0].multiline);
        assert_eq!(item.fields[0].alternative_autocomplete_keys, vec!["name", "operator"]);
        assert_eq!(item.fields[0].auto_increment, vec![-2, -1, 1, 2]);
        assert_eq!(item.fields[0].use_last_as_default, UseLastAsDefault::Force);
        assert_eq!(item.fields[0].text_context.as_deref(), Some("ctx"));
        assert_eq!(item.fields[0].regions, vec!["DE", "AT"]);
        // A disabled off state offers only the on value.
        assert_eq!(item.fields[1].values(), vec!["yes"]);
        assert_eq!(item.fields[1].icon.as_deref(), Some("presets/b.svg"));
        assert_eq!(item.fields[1].match_mode, MatchMode::Key);
        assert!(item.fields[1].delete_if_empty);
        // A default-off check starts in the NOT_SELECTED state (value_off).
        assert_eq!(item.initial_values(None)["c"], "no");
        assert!(matches!(&item.fields[3].kind, FieldKind::Label { text } if text == "L"));
        assert_eq!(item.fields[3].icon_size, 24);
    }

    #[test]
    fn text_values_are_normalized_on_apply_like_josm() {
        let catalog = PresetCatalog::parse(
            r#"<presets><item name="X"><text key="a"/><text key="b" normalize="false"/><text key="c" multiline="true"/></item></presets>"#,
        );
        let item = &catalog.items[0];
        assert_eq!(item.fields[0].normalize_value("  a  b\tc "), "a b c");
        assert_eq!(item.fields[1].normalize_value(" a  b "), " a  b ");
        // Newlines survive in a multiline field, other whitespace collapses.
        assert_eq!(item.fields[2].normalize_value(" a\n b\t c "), "a\n b c");
        let mut target = Tags::new();
        let values: HashMap<String, String> = [
            ("a".to_owned(), "  x   y ".to_owned()),
            ("c".to_owned(), " one\n two ".to_owned()),
        ]
        .into_iter()
        .collect();
        item.apply(&mut target, &values);
        assert_eq!(target.get("a"), Some("x y"));
        assert_eq!(target.get("c"), Some("one\n two"));
    }

    #[test]
    fn combo_entries_keep_their_display_metadata_and_sorting() {
        let catalog = PresetCatalog::parse(
            r#"<presets><item name="X" type="node">
                 <combo key="a">
                   <list_entry value="x" display_value="X ray" short_description="An x" icon="presets/x.svg" icon_size="24" regions="DE" />
                   <list_entry value="y" />
                 </combo>
                 <combo key="b" values="b,a,c" />
                 <combo key="c" values="b,a,c" values_sort="false" />
                 <combo key="d" values="b,a" display_values="Zeta,Alpha" />
                 <combo key="e" values="x" display_values="X" values_no_i18n="true" />
                 <combo key="f" values="x" values_searchable="true" display_values="Excellent" />
               </item></presets>"#,
        );
        assert!(catalog.warnings.is_empty(), "{:?}", catalog.warnings);
        let item = &catalog.items[0];
        let entry = item.fields[0].list_entry("x").unwrap();
        assert_eq!(entry.display_value, "X ray");
        assert_eq!(entry.short_description, "An x");
        assert_eq!(entry.icon.as_deref(), Some("presets/x.svg"));
        assert_eq!(entry.icon_size, 24);
        assert_eq!(entry.regions, vec!["DE"]);
        assert_eq!(item.fields[0].short_description("x"), "An x");
        // values_sort defaults to true and sorts by display text.
        assert_eq!(item.fields[1].values(), vec!["a", "b", "c"]);
        assert_eq!(item.fields[2].values(), vec!["b", "a", "c"]);
        assert_eq!(item.fields[3].values(), vec!["a", "b"]);
        // values_no_i18n shows the raw value, ignoring display_values.
        assert_eq!(item.fields[4].display_value("x"), "x");
        // values_searchable matches the display text, not the raw value.
        assert!(item.matches_query("Excellent"));
        // A non-searchable entry's display text is not searched.
        assert!(!item.matches_query("X ray"));
    }

    #[test]
    fn iso_country_values_from_matches_java() {
        // `java.util.Locale.getISOCountries()` of the JOSM runtime.
        const JAVA: &str = concat!(
            "AD,AE,AF,AG,AI,AL,AM,AO,AQ,AR,AS,AT,AU,AW,AX,AZ,BA,BB,",
            "BD,BE,BF,BG,BH,BI,BJ,BL,BM,BN,BO,BQ,BR,BS,BT,BV,BW,BY,",
            "BZ,CA,CC,CD,CF,CG,CH,CI,CK,CL,CM,CN,CO,CR,CU,CV,CW,CX,",
            "CY,CZ,DE,DJ,DK,DM,DO,DZ,EC,EE,EG,EH,ER,ES,ET,FI,FJ,FK,",
            "FM,FO,FR,GA,GB,GD,GE,GF,GG,GH,GI,GL,GM,GN,GP,GQ,GR,GS,",
            "GT,GU,GW,GY,HK,HM,HN,HR,HT,HU,ID,IE,IL,IM,IN,IO,IQ,IR,",
            "IS,IT,JE,JM,JO,JP,KE,KG,KH,KI,KM,KN,KP,KR,KW,KY,KZ,LA,",
            "LB,LC,LI,LK,LR,LS,LT,LU,LV,LY,MA,MC,MD,ME,MF,MG,MH,MK,",
            "ML,MM,MN,MO,MP,MQ,MR,MS,MT,MU,MV,MW,MX,MY,MZ,NA,NC,NE,",
            "NF,NG,NI,NL,NO,NP,NR,NU,NZ,OM,PA,PE,PF,PG,PH,PK,PL,PM,",
            "PN,PR,PS,PT,PW,PY,QA,RE,RO,RS,RU,RW,SA,SB,SC,SD,SE,SG,",
            "SH,SI,SJ,SK,SL,SM,SN,SO,SR,SS,ST,SV,SX,SY,SZ,TC,TD,TF,",
            "TG,TH,TJ,TK,TL,TM,TN,TO,TR,TT,TV,TW,TZ,UA,UG,UM,US,UY,",
            "UZ,VA,VC,VE,VG,VI,VN,VU,WF,WS,YE,YT,ZA,ZM,ZW"
        );
        let expected: Vec<&str> = JAVA.split(',').collect();
        assert_eq!(ISO_3166_ALPHA2, expected.as_slice());
        // The real catalogue's four values_from fields all get the list.
        let catalog = PresetCatalog::embedded();
        let mut fields = Vec::new();
        for item in &catalog.items {
            walk_fields(&item.fields, &mut fields);
        }
        let from_code: Vec<&&PresetField> = fields
            .iter()
            .filter(|field| field.values_from.as_deref() == Some("java.util.Locale#getISOCountries"))
            .collect();
        assert!(!from_code.is_empty());
        for field in from_code {
            assert_eq!(field.values().len(), ISO_3166_ALPHA2.len());
            assert!(field.values().iter().any(|value| value == "DE"));
            assert!(field.values().iter().any(|value| value == "US"));
        }
        // An unknown values_from is reported and falls back to `values`.
        let catalog = PresetCatalog::parse(
            r#"<presets><item name="X"><combo key="a" values_from="unknown.Class#method" values="x,y"/></item></presets>"#,
        );
        assert_eq!(catalog.items[0].fields[0].values(), vec!["x", "y"]);
        assert!(catalog.warnings.iter().any(|warning| warning.contains("unknown values_from")));
    }

    #[test]
    fn the_full_catalogue_keeps_the_stage_one_attributes() {
        let catalog = PresetCatalog::parse(FULL_PRESETS_XML);
        assert!(catalog.warnings.is_empty(), "{:?}", catalog.warnings);
        let items = &catalog.items;
        // Item-level attributes (no chunk expansion involved).
        assert_eq!(items.iter().filter(|item| item.match_query.is_some()).count(), 3);
        assert!(items.iter().all(|item| item.match_expression.is_none() || item.match_query.is_some()));
        assert_eq!(items.iter().filter(|item| item.preset_name_label).count(), 913);
        assert_eq!(items.iter().filter(|item| item.name_context.is_some()).count(), 55);
        assert_eq!(items.iter().filter(|item| item.icon.is_some()).count(), 905);
        // Field attributes: chunk references may repeat a field, never drop
        // one, so the parsed count is at least the raw XML count.
        let mut fields = Vec::new();
        for item in items {
            walk_fields(&item.fields, &mut fields);
        }
        let count =
            |predicate: &dyn Fn(&PresetField) -> bool| fields.iter().filter(|f| predicate(f)).count();
        assert!(count(&|f| matches!(f.kind, FieldKind::Optional { .. })) >= 275);
        assert!(count(&|f| matches!(f.kind, FieldKind::CheckGroup { .. })) >= 58);
        assert!(count(&|f| matches!(f.kind, FieldKind::Text { .. })) >= 769);
        assert!(count(&|f| matches!(f.kind, FieldKind::Combo { .. })) >= 760);
        assert!(count(&|f| matches!(f.kind, FieldKind::MultiSelect { .. })) >= 26);
        assert!(count(&|f| matches!(f.kind, FieldKind::Check { .. })) >= 528);
        assert!(count(&|f| f.length > 0) >= 101);
        assert!(count(&|f| f.multiline) >= 6);
        assert!(count(&|f| !f.alternative_autocomplete_keys.is_empty()) >= 7);
        assert!(count(&|f| !f.auto_increment.is_empty()) >= 2);
        assert!(count(&|f| f.use_last_as_default.is_force()) >= 22);
        assert!(count(&|f| f.delete_if_empty) >= 22);
        assert!(count(&|f| !f.values_sort) >= 164);
        assert!(count(&|f| f.values_searchable) >= 108);
        assert!(count(&|f| f.rows > 0) >= 10);
        assert!(count(&|f| f.values_from.is_some()) >= 4);
        assert!(count(&|f| f.values_context.is_some()) >= 201);
        assert!(count(&|f| f.values_no_i18n) >= 45);
        assert!(count(&|f| f.text_context.is_some()) >= 70);
        assert!(count(&|f| f.icon.is_some()) >= 23);
        assert!(count(&|f| !f.list_entries.is_empty()) >= 275);
        let entries: usize = fields.iter().map(|f| f.list_entries.len()).sum();
        assert!(entries >= 279);
        assert!(fields
            .iter()
            .flat_map(|f| &f.list_entries)
            .filter(|e| e.icon.is_some())
            .count() >= 148);
        assert!(fields
            .iter()
            .flat_map(|f| &f.list_entries)
            .filter(|e| !e.short_description.is_empty())
            .count() >= 125);
        // The columns of a check group are a positive integer; the catalogue
        // uses 2, 3, 4 and 5.
        let mut column_counts = std::collections::BTreeSet::new();
        for field in &fields {
            if let FieldKind::CheckGroup { columns, .. } = &field.kind {
                assert!(*columns > 0);
                column_counts.insert(*columns);
            }
        }
        assert!(column_counts.contains(&3), "{column_counts:?}");
        assert!(column_counts.contains(&5), "{column_counts:?}");
    }

    #[test]
    fn list_entries_and_multiselect_values_are_read() {
        let catalog = PresetCatalog::parse(
            r#"<presets><item name="X" type="node">
                 <combo key="a"><list_entry value="x"/><list_entry value="y"/></combo>
                 <multiselect key="b" values="p,q" delimiter="," />
               </item></presets>"#,
        );
        let item = &catalog.items[0];
        assert_eq!(item.fields[0].values(), vec!["x", "y"]);
        assert_eq!(item.fields[1].values(), vec!["p", "q"]);
        assert!(
            matches!(&item.fields[1].kind, FieldKind::MultiSelect { delimiter, .. } if delimiter == ",")
        );
    }

    #[test]
    fn value_lists_are_split_with_the_field_delimiter() {
        let catalog = PresetCatalog::parse(
            r#"<presets><item name="X" type="node">
                 <combo key="opening_hours" values="24/7|Mo-Fr 08:00-12:00"
                        display_values="always|weekdays" delimiter="|" />
                 <multiselect key="cuisine" values="pizza;burger" />
                 <combo key="escaped" values="A\, B,one" />
               </item></presets>"#,
        );
        let item = &catalog.items[0];
        // A combo with delimiter="|" keeps the commas inside its entries.
        assert_eq!(item.fields[0].values(), vec!["24/7", "Mo-Fr 08:00-12:00"]);
        assert_eq!(item.fields[0].display_value("24/7"), "always");
        // A multiselect defaults to ';' and values_sort defaults to true,
        // so the display values are in alphanumeric order.
        assert_eq!(item.fields[1].values(), vec!["burger", "pizza"]);
        // A backslash escapes the delimiter.
        assert_eq!(item.fields[2].values(), vec!["A, B", "one"]);
    }

    #[test]
    fn the_builtin_catalog_parses_and_mirrors_the_static_catalog() {
        let catalog = PresetCatalog::parse(BUILTIN_PRESETS_XML);
        assert!(catalog.warnings.is_empty(), "{:?}", catalog.warnings);
        assert!(catalog.len() >= crate::preset::PRESETS.len());
        for preset in crate::preset::PRESETS {
            assert!(
                catalog
                    .search(preset.name)
                    .iter()
                    .any(|item| item.group.ends_with(preset.group)),
                "missing builtin preset {}",
                preset.label()
            );
        }
    }

    #[test]
    fn xml_entities_are_decoded() {
        assert_eq!(
            unescape_xml("a &amp; b &lt;c&gt; &#65; &#x42; &unknown;"),
            "a & b <c> A B &unknown;"
        );
    }

    #[test]
    fn deeply_nested_preset_xml_is_cut_off_at_a_depth_limit() {
        let deep = format!(
            "<presets><group name='G'>{}{}</group><item name='X'/></presets>",
            "<group name='n'>".repeat(100_000),
            "</group>".repeat(100_000)
        );
        let catalog = PresetCatalog::parse(&deep);
        // The depth limit stops the descent without overflowing the stack;
        // whatever is complete at the cut-off is all that is read.
        assert!(catalog.items.len() <= 1, "{:?}", catalog.warnings);
        assert!(!catalog.warnings.is_empty());
    }

    #[test]
    fn a_chunk_reference_bomb_is_bounded() {
        // A chunk that references itself many times would expand
        // exponentially: 50^16 parts without the budget.
        let mut xml = String::from("<presets><chunk id='a'>");
        for _ in 0..50 {
            xml.push_str("<reference ref='a'/>");
        }
        xml.push_str("</chunk><item name='X'><reference ref='a'/></item></presets>");
        let catalog = PresetCatalog::parse(&xml);
        assert_eq!(catalog.items.len(), 1);
        assert!(
            catalog
                .warnings
                .iter()
                .any(|warning| warning.contains("expansion is too large")),
            "{:?}",
            catalog.warnings
        );
    }

    #[test]
    fn role_regex_matching_is_not_exponential() {
        // A recursive matcher explores every split of every `.*`; this
        // pattern and text would take practically forever.
        let pattern = format!("{}x", ".*".repeat(64));
        let text = "a".repeat(4096);
        assert!(!simple_regex_matches(&pattern, &text));
        assert!(simple_regex_matches(
            &format!("{}x", ".*".repeat(8)),
            &format!("{}x", "a".repeat(100))
        ));
        // Consecutive stars and a trailing star still follow String.matches.
        assert!(simple_regex_matches(".*.*", "anything"));
        assert!(!simple_regex_matches("a.*", "ba"));
        assert!(simple_regex_matches("a.*", "a"));
    }

    #[test]
    fn a_malformed_document_is_a_warning() {
        let catalog = PresetCatalog::parse("not xml");
        assert!(catalog.is_empty());
        assert!(!catalog.warnings.is_empty());
        let catalog = PresetCatalog::parse(
            "<presets><item name='X' type='node'><key key='a' value='b'/></item>",
        );
        assert_eq!(catalog.items.len(), 1);
    }

    #[test]
    fn malformed_xml_is_forgiven_without_panicking() {
        // Truncated tags, unterminated attributes, stray closers, a doctype
        // with an unbalanced subset and control characters all stay harmless.
        let documents = [
            "",
            "<",
            "<presets",
            "<presets>",
            "<presets><item name='X'",
            "<presets><item name='X' type='node'><key key='a",
            "<presets><item name='X' type='node'><key key='a' value='b'",
            "<presets><item name='X' type='node'/",
            "<presets></presets></presets>",
            "<!]>",
            "<!DOCTYPE presets [ <!ENTITY x 'y'> ]><presets/>",
            "<!DOCTYPE presets [ ] ]><presets/>",
            "<presets><![CDATA[unterminated</presets>",
            "<presets><item name='X' type='node'><key key='\u{0}\u{1}' value='\u{2}'/></item></presets>",
            "<presets><item name='X' type='unknown,node'><role key='a' count='-1'/><role count='2'/></item></presets>",
            "<presets><item name='X'><combo key='a' values='1,2' display_values='only-one'/></item></presets>",
            "<presets><item name='X'><check key='a' default='maybe'/></item></presets>",
        ];
        for document in documents {
            let _ = PresetCatalog::parse(document);
        }
        // Wrong root element: nothing is read, and the warning says why.
        for document in ["<osm><item name='X'/></osm>", "<presetsx/>"] {
            let catalog = PresetCatalog::parse(document);
            assert!(catalog.is_empty(), "{document}");
            assert!(!catalog.warnings.is_empty(), "{document}");
        }
        // A huge or negative count is just an absent count.
        let catalog = PresetCatalog::parse(
            "<presets><item name='X'><roles><role key='a' count='999999999999'/><role key='b' count='-2'/></roles></item></presets>",
        );
        assert_eq!(catalog.items[0].roles[0].count, None);
        assert_eq!(catalog.items[0].roles[1].count, None);
        // Duplicate attributes keep the first value.
        let catalog = PresetCatalog::parse("<presets><item name='first' name='second'/></presets>");
        assert_eq!(catalog.items[0].name, "first");
    }

    #[test]
    fn the_full_catalogue_parses() {
        let catalog = PresetCatalog::parse(FULL_PRESETS_XML);
        assert!(catalog.warnings.is_empty(), "{:?}", catalog.warnings);
        assert!(catalog.items.len() >= 900, "{} items", catalog.items.len());
        let residential = catalog
            .items
            .iter()
            .find(|item| item.name == "Residential" && item.group.starts_with("Highways"))
            .expect("Residential preset");
        assert_eq!(residential.group, "Highways / Streets");
        assert!(residential.types.contains(&PresetKind::Way));
        assert_eq!(residential.fixed_tags, vec![("highway".to_owned(), "residential".to_owned())]);
        assert!(residential.fields.len() > 5);
        assert!(catalog.items.iter().any(|item| item.name == "Hospital"));
        // The richer elements all occur somewhere in the real catalogue.
        assert!(catalog.items.iter().any(|item| item
            .fields
            .iter()
            .any(|field| matches!(field.kind, FieldKind::MultiSelect { .. }))));
        assert!(catalog.items.iter().any(|item| item
            .fields
            .iter()
            .any(|field| matches!(field.kind, FieldKind::Space))));
        assert!(catalog.items.iter().any(|item| !item.preset_links.is_empty()));
        assert!(catalog.items.iter().any(|item| !item.links.is_empty()));
        // Menu separators are structure, kept for the Presets menu instead of
        // being reported as skipped elements.
        assert!(!catalog.separators.is_empty());
        assert!(!catalog.groups.is_empty());
        assert!(!catalog.skipped.iter().any(|(name, _)| name == "separator"));
    }

    /// The element names of a preset document, for the catalogue audit.
    fn element_names(xml: &str) -> Vec<String> {
        let mut names = Vec::new();
        let mut rest = xml;
        while let Some(start) = rest.find('<') {
            rest = &rest[start..];
            if rest.starts_with("<!--") || rest.starts_with("<![CDATA[") {
                let marker = if rest.starts_with("<!--") { "-->" } else { "]]>" };
                match rest.find(marker) {
                    Some(end) => rest = &rest[end + marker.len()..],
                    None => break,
                }
                continue;
            }
            if rest.starts_with("<?") || rest.starts_with("<!") || rest.starts_with("</") {
                match rest.find('>') {
                    Some(end) => rest = &rest[end + 1..],
                    None => break,
                }
                continue;
            }
            let after = &rest[1..];
            let end = after
                .find(|c: char| c.is_whitespace() || c == '>' || c == '/')
                .unwrap_or(after.len());
            names.push(after[..end].to_owned());
            rest = &after[end..];
        }
        names
    }

    #[test]
    fn the_full_catalogue_keeps_every_upstream_item() {
        // The vendored file is JOSM's defaultpresets.xml byte for byte (see
        // PRESETS.md); the reader must not drop an item on the way in.
        let catalog = PresetCatalog::parse(FULL_PRESETS_XML);
        let raw_items = FULL_PRESETS_XML.match_indices("<item ").count();
        assert_eq!(raw_items, 914, "upstream defaultpresets.xml has 914 items");
        assert_eq!(catalog.items.len(), raw_items, "every <item> is parsed");
        assert!(catalog.warnings.is_empty(), "{:?}", catalog.warnings);
    }

    #[test]
    fn the_full_catalogue_only_uses_elements_the_reader_understands() {
        // A refreshed upstream file that starts using a new preset element
        // must fail this test instead of being skipped silently.
        let supported = [
            "presets", "group", "item", "chunk", "reference", "separator",
            "item_separator", "key", "text", "combo", "multiselect", "check",
            "checkgroup", "optional", "roles", "role", "space", "label", "link",
            "preset_link", "list_entry",
        ];
        for name in element_names(FULL_PRESETS_XML) {
            assert!(
                supported.contains(&name.as_str()),
                "unsupported preset element <{name}> in the vendored catalogue"
            );
        }
    }

    #[test]
    fn unknown_elements_are_skipped_without_panic() {
        let catalog = PresetCatalog::parse(
            r#"<presets>
                 <group name="G">
                   <item name="X" type="node">
                     <key key="amenity" value="bench" />
                     <mystery foo="1"><combo key="nested" /></mystery>
                     <combo key="surface" values="a,b" />
                   </item>
                 </group>
                 <frobnicator><item name="Hidden" type="node" /></frobnicator>
               </presets>"#,
        );
        assert_eq!(catalog.items.len(), 1);
        assert_eq!(catalog.items[0].name, "X");
        assert_eq!(catalog.items[0].fields.len(), 1, "unknown element is not recursed");
        assert!(
            catalog
                .skipped
                .iter()
                .any(|(name, count)| name == "mystery" && *count == 1)
        );
        assert!(catalog.skipped.iter().any(|(name, _)| name == "frobnicator"));
    }

    #[test]
    fn combo_display_values_are_parallel_to_values() {
        let catalog = PresetCatalog::parse(
            r#"<presets><item name="X" type="node">
                 <combo key="a" values="x,y" display_values="X ray,Yankee" />
                 <multiselect key="b"><list_entry value="p" display_value="Papa" /></multiselect>
               </item></presets>"#,
        );
        let item = &catalog.items[0];
        assert_eq!(item.fields[0].display_value("x"), "X ray");
        assert_eq!(item.fields[0].display_value("y"), "Yankee");
        assert_eq!(item.fields[0].display_value("unknown"), "unknown");
        assert_eq!(item.fields[1].display_value("p"), "Papa");
    }

    #[test]
    fn layout_fields_do_not_become_tags() {
        let catalog = PresetCatalog::parse(
            r#"<presets><item name="X" type="node">
                 <space />
                 <label text="A label" />
                 <key key="amenity" value="bench" />
               </item></presets>"#,
        );
        let item = &catalog.items[0];
        assert!(matches!(item.fields[0].kind, FieldKind::Space));
        assert!(matches!(item.fields[1].kind, FieldKind::Label { .. }));
        let values = item.initial_values(None);
        assert!(!values.contains_key(""));
        let mut target = tags(&[]);
        item.apply(&mut target, &values);
        assert_eq!(target.get("amenity"), Some("bench"));
        assert_eq!(target.len(), 1);
    }

    #[test]
    fn the_full_catalogue_has_no_value_or_name_templates() {
        // The vendored defaultpresets.xml uses neither, so their tests are
        // synthetic; a refreshed catalogue that starts using them should make
        // this fail and point at the new coverage.
        let catalog = PresetCatalog::embedded();
        assert!(catalog
            .items
            .iter()
            .all(|item| item.name_template.is_none() && item.name_template_filter.is_none()));
        let mut fields = Vec::new();
        for item in &catalog.items {
            walk_fields(&item.fields, &mut fields);
        }
        assert!(fields.iter().all(|field| field.value_template.is_none()));
    }

    #[test]
    fn the_embedded_catalog_is_the_full_one() {
        let catalog = PresetCatalog::embedded();
        assert!(catalog.len() >= 900);
        assert!(catalog.warnings.is_empty());
    }

    #[test]
    fn adding_a_directory_reads_every_xml_file() {
        let dir = std::env::temp_dir().join(format!("rosm-preset-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.xml"), SAMPLE).unwrap();
        std::fs::write(
            dir.join("b.xml"),
            r#"<presets><item name="B" type="node"><key key="b" value="1"/></item></presets>"#,
        )
        .unwrap();
        std::fs::write(dir.join("ignored.txt"), "not xml").unwrap();
        let mut catalog = PresetCatalog::default();
        assert_eq!(catalog.add_path(&dir), 4);
        let _ = std::fs::remove_dir_all(dir);
    }

    fn temp_preset_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "rosm-preset-{name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_custom_file_adds_its_group_and_preset_and_is_listed() {
        let dir = temp_preset_dir("custom");
        std::fs::write(
            dir.join("mine.xml"),
            r#"<presets><group name="My group">
                 <item name="My preset" type="node">
                   <key key="amenity" value="bench" />
                   <combo key="material" values="wood,metal" />
                 </item>
               </group></presets>"#,
        )
        .unwrap();
        let mut catalog = PresetCatalog::embedded().clone();
        let builtin = catalog.len();
        assert_eq!(catalog.add_path(&dir), 1);
        assert_eq!(catalog.len(), builtin + 1);
        assert!(catalog
            .items
            .iter()
            .any(|item| item.name == "My preset" && item.group == "My group"));
        let source = catalog.sources.last().unwrap();
        assert_eq!(source.preset_count, 1);
        assert!(source.error.is_none(), "{:?}", source.error);
        assert!(source.path.as_ref().unwrap().ends_with("mine.xml"));
        assert!(catalog.menu.iter().any(|entry| matches!(
            &entry.entry,
            PresetMenuEntryKind::Group(path) if path == "My group"
        )));
        assert!(catalog.menu.iter().any(|entry| {
            entry.group == "My group"
                && matches!(&entry.entry,
                    PresetMenuEntryKind::Item(index) if catalog.items[*index].name == "My preset")
        }));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_malformed_file_is_listed_with_an_error_and_skipped() {
        let dir = temp_preset_dir("malformed");
        std::fs::write(dir.join("bad.xml"), "this is not preset xml").unwrap();
        std::fs::write(
            dir.join("good.xml"),
            r#"<presets><item name="Good" type="node"><key key="a" value="b"/></item></presets>"#,
        )
        .unwrap();
        let mut catalog = PresetCatalog::embedded().clone();
        let before = catalog.len();
        assert_eq!(catalog.add_path(&dir), 1);
        assert_eq!(catalog.len(), before + 1);
        let bad = catalog
            .sources
            .iter()
            .find(|source| source.name.ends_with("bad.xml"))
            .expect("the broken file is listed");
        assert!(bad.error.is_some(), "the error is shown");
        assert_eq!(bad.preset_count, 0);
        // The built-in catalogue and the good file still work.
        assert!(catalog.items.iter().any(|item| item.name == "Hospital"));
        assert!(catalog.items.iter().any(|item| item.name == "Good"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn reloading_picks_up_a_newly_added_file() {
        let dir = temp_preset_dir("reload");
        std::fs::write(
            dir.join("a.xml"),
            r#"<presets><item name="A" type="node"><key key="a" value="1"/></item></presets>"#,
        )
        .unwrap();
        let first = PresetCatalog::load_from(std::slice::from_ref(&dir));
        assert_eq!(first.sources.last().unwrap().preset_count, 1);
        std::fs::write(
            dir.join("b.xml"),
            r#"<presets><item name="B" type="node"><key key="b" value="2"/></item></presets>"#,
        )
        .unwrap();
        let second = PresetCatalog::load_from(std::slice::from_ref(&dir));
        assert_eq!(second.sources.len(), first.sources.len() + 1);
        assert_eq!(
            second
                .sources
                .iter()
                .rev()
                .take(2)
                .map(|source| source.preset_count)
                .sum::<usize>(),
            2
        );
        assert_eq!(second.len(), first.len() + 1);
        assert!(second.items.iter().any(|item| item.name == "A"));
        assert!(second.items.iter().any(|item| item.name == "B"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_clashing_custom_preset_is_renamed_unless_it_overrides() {
        let dir = temp_preset_dir("clash");
        std::fs::write(
            dir.join("clash.xml"),
            r#"<presets><item name="Bench" type="node"><key key="amenity" value="bench"/></item></presets>"#,
        )
        .unwrap();
        let mut catalog = PresetCatalog::parse(SAMPLE);
        let before = catalog.len();
        assert_eq!(catalog.add_path(&dir), 1);
        assert_eq!(catalog.len(), before + 1, "the built-in is kept");
        assert!(catalog.items.iter().any(|item| item.name == "Bench (custom)"));
        let source = catalog.sources.last().unwrap();
        assert!(source.notes.iter().any(|note| note.contains("renamed")), "{:?}", source.notes);

        std::fs::write(
            dir.join("clash.xml"),
            r#"<presets><item name="Bench" type="node" override="true"><key key="amenity" value="bench"/><key key="material" value="wood"/></item></presets>"#,
        )
        .unwrap();
        let mut catalog = PresetCatalog::parse(SAMPLE);
        assert_eq!(catalog.add_path(&dir), 1);
        assert_eq!(catalog.len(), before, "the override replaces the built-in");
        let bench = catalog.items.iter().find(|item| item.name == "Bench").unwrap();
        assert!(bench.fixed_tags.iter().any(|(key, _)| key == "material"));
        assert!(catalog.sources.last().unwrap().notes.iter().any(|note| note.contains("overrides")));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn preset_paths_honour_the_directory_override() {
        use std::ffi::OsStr;
        let home = OsStr::new("/home/user");
        let paths = installed_preset_paths_from(None, None, Some(home));
        assert_eq!(paths[0], std::path::PathBuf::from("/home/user/.config/rosm/presets"));
        let paths = installed_preset_paths_from(Some(OsStr::new("/custom/presets")), None, Some(home));
        assert_eq!(paths[0], std::path::PathBuf::from("/custom/presets"));
        let paths = installed_preset_paths_from(None, Some(OsStr::new("/a:/b")), Some(home));
        assert_eq!(
            paths,
            vec![std::path::PathBuf::from("/a"), std::path::PathBuf::from("/b")]
        );
    }

    #[test]
    fn a_ten_thousand_item_file_loads_in_bounded_time() {
        let dir = temp_preset_dir("ten-thousand");
        let mut xml = String::from("<presets>");
        for index in 0..10_000 {
            xml.push_str(&format!(
                "<item name=\"Item {index}\" type=\"node\">\
                   <key key=\"amenity\" value=\"v{index}\"/>\
                 </item>"
            ));
        }
        xml.push_str("</presets>");
        std::fs::write(dir.join("big.xml"), xml).unwrap();
        let mut catalog = PresetCatalog::default();
        let started = std::time::Instant::now();
        let added = catalog.add_path(&dir);
        let elapsed = started.elapsed();
        assert_eq!(added, 10_000);
        assert_eq!(catalog.len(), 10_000);
        assert!(
            elapsed < std::time::Duration::from_secs(3),
            "loading 10k presets took {elapsed:?}"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn duplicate_ids_in_one_file_are_renamed_not_lost() {
        let dir = temp_preset_dir("duplicate");
        std::fs::write(
            dir.join("twice.xml"),
            r#"<presets>
              <item name="Twin" type="node"><key key="amenity" value="bench"/></item>
              <item name="Twin" type="node"><key key="amenity" value="bench"/><key key="backrest" value="yes"/></item>
            </presets>"#,
        )
        .unwrap();
        let mut catalog = PresetCatalog::default();
        assert_eq!(catalog.add_path(&dir), 2);
        assert_eq!(catalog.len(), 2, "the clashing preset is kept under a new name");
        assert_eq!(catalog.items[0].name, "Twin");
        assert_eq!(catalog.items[1].name, "Twin (custom)");
        assert!(
            catalog.sources.last().unwrap().notes.iter().any(|note| note.contains("renamed")),
            "{:?}",
            catalog.sources.last().unwrap().notes
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_huge_text_field_value_is_kept_without_blowing_up() {
        let value = "x".repeat(2 * 1024 * 1024);
        let xml = format!(
            "<presets><item name=\"Huge\" type=\"node\">\
               <text key=\"note\" default=\"{value}\"/>\
             </item></presets>"
        );
        let catalog = PresetCatalog::parse(&xml);
        assert_eq!(catalog.items.len(), 1);
        assert_eq!(catalog.items[0].fields.len(), 1);
        assert_eq!(catalog.items[0].fields[0].key, "note");
        match &catalog.items[0].fields[0].kind {
            FieldKind::Text { default } => {
                assert_eq!(default.as_deref().map(str::len), Some(value.len()));
            }
            other => panic!("expected a text field, got {other:?}"),
        }
    }

    #[test]
    fn menu_groups_and_separators_keep_document_order() {
        let catalog = PresetCatalog::parse(
            r#"<presets>
                 <group name="Highways" icon="presets/way.svg" name_context="menu">
                   <item name="Residential" type="way" />
                   <separator />
                   <group name="Streets">
                     <item name="Service" type="way" />
                   </group>
                 </group>
                 <item name="Bench" type="node" />
               </presets>"#,
        );
        assert!(catalog.warnings.is_empty(), "{:?}", catalog.warnings);
        let highways = catalog
            .groups
            .iter()
            .find(|group| group.path == "Highways")
            .expect("Highways group");
        assert_eq!(highways.name, "Highways");
        assert_eq!(highways.icon.as_deref(), Some("presets/way.svg"));
        assert_eq!(highways.name_context.as_deref(), Some("menu"));
        assert!(catalog.groups.iter().any(|group| group.path == "Highways / Streets"));
        assert_eq!(catalog.separators.len(), 1);
        assert_eq!(catalog.separators[0].group, "Highways");
        assert_eq!(catalog.separators[0].before, 1);
        // The menu keeps every entry in document order: the group, then its
        // preset, the separator and the child group, then the child's preset.
        assert_eq!(
            catalog.menu,
            vec![
                PresetMenuEntry {
                    group: String::new(),
                    entry: PresetMenuEntryKind::Group("Highways".to_owned()),
                },
                PresetMenuEntry {
                    group: "Highways".to_owned(),
                    entry: PresetMenuEntryKind::Item(0),
                },
                PresetMenuEntry {
                    group: "Highways".to_owned(),
                    entry: PresetMenuEntryKind::Separator,
                },
                PresetMenuEntry {
                    group: "Highways".to_owned(),
                    entry: PresetMenuEntryKind::Group("Highways / Streets".to_owned()),
                },
                PresetMenuEntry {
                    group: "Highways / Streets".to_owned(),
                    entry: PresetMenuEntryKind::Item(1),
                },
                PresetMenuEntry {
                    group: String::new(),
                    entry: PresetMenuEntryKind::Item(2),
                },
            ]
        );
        assert!(catalog.skipped.is_empty());
    }

    #[test]
    fn ranked_search_scores_name_group_tags_and_favorites() {
        let catalog = PresetCatalog::parse(
            r#"<presets>
                 <item name="Bus stop" type="node"><key key="highway" value="bus_stop" /></item>
                 <item name="Restaurant" type="node"><key key="amenity" value="restaurant" /></item>
                 <item name="Bench" type="node"><key key="amenity" value="bench" /></item>
               </presets>"#,
        );
        let favorites = HashMap::new();
        let ids = |results: Vec<PresetSearchResult<'_>>| -> Vec<(String, i32)> {
            results
                .into_iter()
                .map(|result| (result.item.name.clone(), result.classification))
                .collect()
        };
        // A name match scores 300 + 2 for a prefix match.
        assert_eq!(ids(catalog.ranked_search("rest", false, &favorites)), vec![("Restaurant".to_owned(), 302)]);
        // Group matches are 200 + 2, tied presets sorted by name.
        assert_eq!(
            ids(catalog.ranked_search("amenities", false, &favorites)),
            Vec::<(String, i32)>::new(),
            "the group is not called amenities"
        );
        let catalog = PresetCatalog::parse(
            r#"<presets>
                 <group name="Amenities">
                   <item name="Restaurant" type="node"><key key="amenity" value="restaurant" /></item>
                   <item name="Bench" type="node"><key key="amenity" value="bench" /></item>
                 </group>
               </presets>"#,
        );
        assert_eq!(
            ids(catalog.ranked_search("amenities", false, &favorites)),
            vec![("Bench".to_owned(), 202), ("Restaurant".to_owned(), 202)]
        );
        // Tag matches count only when "Search in tags" is on.
        assert!(catalog.ranked_search("bench", false, &favorites).iter().any(|result| result.item.name == "Bench"));
        assert_eq!(
            ids(catalog.ranked_search("restaurant", true, &favorites)),
            vec![("Restaurant".to_owned(), 302)]
        );
        // Favorites add JOSM's boost to every hit.
        let mut favorites = HashMap::new();
        favorites.insert(catalog.items[1].id(), CLASSIFICATION_IN_FAVORITES);
        assert_eq!(
            ids(catalog.ranked_search("amenities", false, &favorites)),
            vec![("Bench".to_owned(), 502), ("Restaurant".to_owned(), 202)]
        );
        // An empty query matches every preset.
        assert_eq!(catalog.ranked_search("", false, &favorites).len(), 2);
    }

    #[test]
    fn deaccented_punctuation_free_matching_finds_names() {
        let catalog = PresetCatalog::parse(
            r#"<presets><item name="Café de l'Église" type="node" /></presets>"#,
        );
        let favorites = HashMap::new();
        assert_eq!(catalog.ranked_search("cafe eglise", false, &favorites).len(), 1);
        assert_eq!(catalog.ranked_search("CAFÉ", false, &favorites).len(), 1);
        // A group/name query constrains the group first.
        assert!(catalog.ranked_search("nowhere/cafe", false, &favorites).is_empty());
    }

    #[test]
    fn usage_reports_unique_mixed_unused_and_split_values() {
        let a = tags(&[("surface", "asphalt"), ("bridge", "yes")]);
        let b = tags(&[("surface", "gravel"), ("bridge", "yes")]);
        let c = tags(&[("name", "x"), ("bridge", "yes")]);
        let maps = [&a, &b, &c];
        let surface = PresetUsage::determine(&maps, "surface");
        assert!(!surface.has_unique_value());
        assert!(!surface.unused());
        assert!(surface.had_empty, "one primitive lacks surface");
        assert_eq!(surface.values.len(), 2);
        let bridge = PresetUsage::determine(&maps, "bridge");
        assert!(bridge.has_unique_value());
        assert_eq!(bridge.first(), Some("yes"));
        let missing = PresetUsage::determine(&maps, "missing");
        assert!(missing.unused());
        assert!(missing.had_keys);
        let multi = tags(&[("route", "bus;tram")]);
        let split = PresetUsage::determine(&[&multi], "route").split_values(";");
        assert_eq!(split.values.keys().cloned().collect::<Vec<_>>(), vec!["bus", "tram"]);
    }

    #[test]
    fn form_values_show_common_mixed_and_josm_defaults() {
        let catalog = PresetCatalog::parse(
            r#"<presets><item name="X" type="node">
                 <combo key="surface" default="asphalt" values="asphalt,gravel" />
                 <check key="bridge" default="on" value_on="yes" value_off="no" />
                 <text key="name" />
               </item></presets>"#,
        );
        let item = &catalog.items[0];
        let a = tags(&[("surface", "gravel"), ("bridge", "yes"), ("name", "Main")]);
        let b = tags(&[("surface", "asphalt"), ("bridge", "no"), ("name", "Main")]);
        let values = item.form_values(&[&a, &b], &HashMap::new(), false, false, 0);
        assert_eq!(values["surface"].value, DIFFERENT_VALUE);
        assert_eq!(values["surface"].original.as_deref(), Some(DIFFERENT_VALUE));
        assert!(!values["surface"].changed(), "an untouched mixed value is not applied");
        assert_eq!(values["bridge"].value, DIFFERENT_VALUE);
        assert!(!values["bridge"].changed());
        assert_eq!(values["name"].value, "Main");
        assert_eq!(values["name"].original.as_deref(), Some("Main"));
        // An untagged primitive gets the defaults, which are then applied.
        let empty = item.form_values(&[], &HashMap::new(), false, false, 0);
        assert_eq!(empty["surface"].value, "asphalt");
        assert_eq!(empty["surface"].original, None);
        assert!(empty["surface"].changed());
        assert_eq!(empty["bridge"].value, "yes");
        assert!(empty["bridge"].changed());
        // A tagged primitive without the key gets no default.
        let tagged = tags(&[("name", "Main")]);
        let tagged = item.form_values(&[&tagged], &HashMap::new(), false, false, 0);
        assert_eq!(tagged["surface"].value, "");
        assert!(!tagged["surface"].changed());
        // Editing a mixed value makes it apply.
        let mut edited = values["surface"].clone();
        edited.value = "gravel".to_owned();
        assert!(edited.changed());
    }

    #[test]
    fn a_link_href_is_kept_next_to_the_wiki_link() {
        let catalog = PresetCatalog::parse(
            r#"<presets><item name="X"><link wiki="Page" /><link href="https://example.org/x" /></item></presets>"#,
        );
        assert_eq!(
            catalog.items[0].links,
            vec![
                "https://wiki.openstreetmap.org/wiki/Page".to_owned(),
                "https://example.org/x".to_owned()
            ]
        );
    }

    #[test]
    fn value_template_renders_variables_and_conditions() {
        let catalog = PresetCatalog::parse(
            r#"<presets><item name="X"><text key="label" value_template="{name} ?{ highway 'road' | 'other' }" /></item></presets>"#,
        );
        assert!(catalog.warnings.is_empty(), "{:?}", catalog.warnings);
        let template = catalog.items[0].fields[0]
            .value_template
            .as_ref()
            .expect("parsed template");
        assert_eq!(
            template.render(&tags(&[("name", "Main"), ("highway", "residential")])),
            "Main road"
        );
        assert_eq!(template.render(&tags(&[("name", "Main")])), "Main other");
    }

    #[test]
    fn value_template_context_switch_parses_and_degrades_without_a_primitive() {
        let catalog = PresetCatalog::parse(
            r#"<presets><item name="X">
                 <text key="label" value_template="!{ parent 'name' }" />
               </item></presets>"#,
        );
        assert!(catalog.warnings.is_empty(), "{:?}", catalog.warnings);
        let template = catalog.items[0].fields[0]
            .value_template
            .as_ref()
            .expect("parsed template");
        assert!(template.has_context_switch());
        // A bare tag map has no primitive to walk: JOSM still runs the
        // empty-provider pass, so static text renders.
        assert_eq!(template.render(&tags(&[("name", "Main")])), "name");
    }

    #[test]
    fn an_entity_bomb_is_not_expanded_and_parses_quickly() {
        let dir = temp_preset_dir("entity-bomb");
        let mut xml = String::from("<!DOCTYPE presets [\n");
        xml.push_str("<!ENTITY a \"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\">\n");
        for level in 1..=10 {
            let previous = if level == 1 {
                "&a;".to_owned()
            } else {
                format!("&l{};", level - 1)
            };
            xml.push_str(&format!(
                "<!ENTITY l{level} \"{}\">\n",
                previous.repeat(10)
            ));
        }
        xml.push_str("]>\n<presets><item name=\"Bomb &l10;\" type=\"node\"/></presets>");
        std::fs::write(dir.join("bomb.xml"), xml).unwrap();
        let mut catalog = PresetCatalog::default();
        let started = std::time::Instant::now();
        let added = catalog.add_path(&dir);
        let elapsed = started.elapsed();
        assert_eq!(added, 1);
        // The reader never expands custom entities: the reference stays text.
        assert!(
            catalog.items[0].name.contains("&l10;"),
            "the entity was not expanded: {:?}",
            catalog.items[0].name
        );
        assert!(
            elapsed < std::time::Duration::from_secs(2),
            "the entity bomb took {elapsed:?}"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    use crate::model::{Member, Node, Relation, Way};

    fn add_node(data: &mut DataSet, id: i64, tags: &[(&str, &str)]) {
        let mut node = Node::new(id, 52.5, 13.4);
        for (key, value) in tags {
            node.tags.put(*key, *value);
        }
        data.nodes.insert(id, node);
    }

    fn add_way(data: &mut DataSet, id: i64, nodes: &[i64], tags: &[(&str, &str)]) {
        let mut way = Way::new(id);
        way.nodes = nodes.to_vec();
        for (key, value) in tags {
            way.tags.put(*key, *value);
        }
        data.ways.insert(id, way);
    }

    fn add_relation(
        data: &mut DataSet,
        id: i64,
        tags: &[(&str, &str)],
        nodes: &[i64],
        relations: &[i64],
    ) {
        let mut relation = Relation::new(id);
        for (key, value) in tags {
            relation.tags.put(*key, *value);
        }
        for node in nodes {
            relation.members.push(Member {
                kind: "node".to_owned(),
                id: *node,
                role: String::new(),
            });
        }
        for parent in relations {
            relation.members.push(Member {
                kind: "relation".to_owned(),
                id: *parent,
                role: String::new(),
            });
        }
        data.relations.insert(id, relation);
    }

    fn parse_template(text: &str) -> ValueTemplate {
        ValueTemplate::parse(text).unwrap_or_else(|error| panic!("{text:?}: {error}"))
    }

    #[test]
    fn context_switch_walks_parents_like_josm() {
        let mut data = DataSet::default();
        add_node(&mut data, 1, &[("type", "type1")]);
        add_relation(
            &mut data,
            1,
            &[("type", "parent1"), ("name", "name_parent1")],
            &[1],
            &[],
        );
        add_relation(
            &mut data,
            2,
            &[("type", "parent2"), ("name", "name_parent2")],
            &[1],
            &[],
        );
        let context = TemplatePrimitives::from_dataset(&data, Primitive::Node(1), 100);
        assert_eq!(
            parse_template("!{parent() type=parent2 '{name}'}").render_context(&context),
            "name_parent2"
        );
    }

    #[test]
    fn context_switch_combines_sets_with_and_or_and_nesting() {
        // JOSM's testSetAnd.
        let mut data = DataSet::default();
        add_node(&mut data, 1, &[("type", "child")]);
        add_relation(
            &mut data,
            1,
            &[
                ("type", "parent"),
                ("subtype", "parent"),
                ("name", "name_parent1"),
            ],
            &[1],
            &[],
        );
        let context = TemplatePrimitives::from_dataset(&data, Primitive::Node(1), 100);
        assert_eq!(
            parse_template(
                "!{(parent(type=child) type=parent) & (parent type=child subtype=parent) '{name}'}"
            )
            .render_context(&context),
            "name_parent1"
        );

        // JOSM's testSetOr: both children refer to both parents.
        let mut data = DataSet::default();
        add_node(&mut data, 1, &[("type", "type1")]);
        add_node(&mut data, 2, &[("type", "type2")]);
        add_relation(
            &mut data,
            1,
            &[("type", "parent1"), ("name", "name_parent1")],
            &[1, 2],
            &[],
        );
        add_relation(
            &mut data,
            2,
            &[("type", "parent2"), ("name", "name_parent2")],
            &[1, 2],
            &[],
        );
        let template = parse_template(
            "!{(parent(type=type1) type=parent1) | (parent type=type2 type=parent2) '{name}'}",
        );
        let child1 = TemplatePrimitives::from_dataset(&data, Primitive::Node(1), 100);
        let child2 = TemplatePrimitives::from_dataset(&data, Primitive::Node(2), 100);
        assert_eq!(template.render_context(&child1), "name_parent1");
        assert_eq!(template.render_context(&child2), "name_parent2");

        // JOSM's testMultilevel.
        let mut data = DataSet::default();
        add_node(&mut data, 1, &[("type", "type1")]);
        add_node(&mut data, 2, &[("type", "type2")]);
        add_relation(
            &mut data,
            1,
            &[("type", "parent1"), ("name", "name_parent1")],
            &[1, 2],
            &[],
        );
        add_relation(
            &mut data,
            2,
            &[("type", "parent2"), ("name", "name_parent2")],
            &[1, 2],
            &[],
        );
        add_relation(
            &mut data,
            3,
            &[("type", "grandparent"), ("name", "grandparent_name")],
            &[],
            &[1],
        );
        let template = parse_template(
            "!{(parent(parent(type=type1)) type=grandparent) | (parent type=type2 type=parent2) '{name}'}",
        );
        let child1 = TemplatePrimitives::from_dataset(&data, Primitive::Node(1), 100);
        let child2 = TemplatePrimitives::from_dataset(&data, Primitive::Node(2), 100);
        let mut out = String::new();
        out.push_str(&template.render_context(&child1));
        out.push_str(&template.render_context(&child2));
        assert_eq!(out, "grandparent_namename_parent2");
    }

    #[test]
    fn context_switch_walks_children_like_josm() {
        let mut data = DataSet::default();
        add_node(&mut data, 1, &[("type", "child1"), ("name", "child1")]);
        add_node(&mut data, 2, &[("type", "child2"), ("name", "child2")]);
        add_relation(&mut data, 1, &[("type", "type1")], &[1, 2], &[]);
        add_relation(&mut data, 2, &[("type", "type2")], &[1, 2], &[]);
        let template = parse_template(
            "!{((child(type=type1) type=child1) | (child type=type2 type=child2)) type=child2 '{name}'}",
        );
        let parent2 = TemplatePrimitives::from_dataset(&data, Primitive::Relation(2), 100);
        assert_eq!(template.render_context(&parent2), "child2");
    }

    #[test]
    fn context_switch_errors_are_reported_at_parse_time() {
        for text in [
            "!{ 'name' }",
            "!{-parent() '{name}'}",
            "!{parent() | type=type1 '{name}'}",
            "!{parent( '{name}'}",
        ] {
            assert!(ValueTemplate::parse(text).is_err(), "{text:?} should not parse");
        }
    }

    #[test]
    fn context_switch_special_variables_read_the_primitive() {
        let mut data = DataSet::default();
        add_node(
            &mut data,
            7,
            &[("name", "waypointName"), ("special:key", "specialKey")],
        );
        let context = TemplatePrimitives::from_dataset(&data, Primitive::Node(7), 100);
        let template = parse_template(
            "{name}u{special:localName}u{special:special:key}u{special:id}u{special:everything}",
        );
        assert_eq!(
            template.render_context(&context),
            "waypointNameuwaypointNameuspecialKeyu7uid=, localname=, name=waypointName, special:key=specialKey"
        );
    }

    #[test]
    fn a_context_switch_snapshot_is_bounded() {
        let mut data = DataSet::default();
        for id in 1..=20 {
            add_node(&mut data, id, &[]);
        }
        let mut way_nodes = Vec::new();
        for id in 1..=20 {
            add_way(&mut data, 100 + id, &[1], &[]);
            way_nodes.push(100 + id);
        }
        let context = TemplatePrimitives::from_dataset(&data, Primitive::Node(1), 5);
        assert_eq!(context.len(), 5);
        assert_eq!(context.root().id, 1);
        let _ = way_nodes;
    }

    #[test]
    fn name_templates_are_parsed_and_selected_like_josm() {
        let catalog = PresetCatalog::parse(
            r#"<presets>
                 <item name="Named node" type="node"
                       name_template_filter="amenity=cafe" name_template="{name} (cafe)" />
                 <item name="Residential" type="way" name_template="{name} [{ref}]">
                   <key key="highway" value="residential" />
                 </item>
               </presets>"#,
        );
        assert!(catalog.warnings.is_empty(), "{:?}", catalog.warnings);
        assert!(catalog.has_name_templates);
        let mut data = DataSet::default();
        add_node(&mut data, 1, &[("amenity", "cafe"), ("name", "Café")]);
        add_node(&mut data, 2, &[("amenity", "bench"), ("name", "Bench")]);
        add_way(
            &mut data,
            10,
            &[1, 2],
            &[("highway", "residential"), ("name", "Main"), ("ref", "B 1")],
        );
        let cafe = TemplatePrimitives::from_dataset(&data, Primitive::Node(1), 100);
        assert_eq!(catalog.format_name(&cafe).as_deref(), Some("Café (cafe)"));
        assert_eq!(
            catalog.format_name_for(&data, Primitive::Node(1), 100).as_deref(),
            Some("Café (cafe)")
        );
        // The filter rejects the bench node, and its preset's own matching
        // (amenity=cafe) still sees no match either.
        let bench = TemplatePrimitives::from_dataset(&data, Primitive::Node(2), 100);
        assert_eq!(catalog.format_name(&bench), None);
        let way = TemplatePrimitives::from_dataset(&data, Primitive::Way(10), 100);
        assert_eq!(catalog.format_name(&way).as_deref(), Some("Main [B 1]"));
    }

    #[test]
    fn regions_inherit_from_the_group_chain_but_exclude_does_not() {
        let catalog = PresetCatalog::parse(
            r#"<presets>
                 <group name="G" regions="DE,AT" exclude_regions="true">
                   <group name="H">
                     <item name="Inherited" type="node" />
                   </group>
                   <item name="Own" type="node" regions="FR" />
                   <item name="Empty" type="node" regions="" />
                   <item name="Excluded" type="node" exclude_regions="true" />
                 </group>
               </presets>"#,
        );
        let item = |name: &str| catalog.items.iter().find(|item| item.name == name).unwrap();
        assert_eq!(catalog.effective_regions(item("Inherited")), Some(&["DE".to_owned(), "AT".to_owned()][..]));
        assert_eq!(catalog.effective_regions(item("Own")), Some(&["FR".to_owned()][..]));
        // The item's own (empty) declaration wins over the group's.
        assert_eq!(catalog.effective_regions(item("Empty")), Some(&[][..]));
        assert_eq!(catalog.effective_regions(item("Excluded")), Some(&["DE".to_owned(), "AT".to_owned()][..]));
        assert!(item("Excluded").exclude_regions, "exclude_regions is the item's own");
        let outside = PresetCatalog::parse(r#"<presets><item name="X" type="node" /></presets>"#);
        assert_eq!(outside.effective_regions(&outside.items[0]), None);
        // A <key> is a RegionSpecific KeyedItem too.
        let keyed = PresetCatalog::parse(
            r#"<presets><item name="X"><key key="a" value="b" regions="DE" exclude_regions="true"/></item></presets>"#,
        );
        let key_region = &keyed.items[0].key_regions[0];
        assert_eq!(key_region.key, "a");
        assert_eq!(key_region.value.as_deref(), Some("b"));
        assert_eq!(key_region.regions, vec!["DE"]);
        assert!(key_region.exclude_regions);
    }

    #[test]
    fn relation_role_member_expressions_make_a_preset_applicable() {
        let catalog = PresetCatalog::parse(
            r#"<presets>
                 <item name="Route" type="relation">
                   <key key="type" value="route" />
                   <roles>
                     <role key="stop" member_expression="public_transport=stop_position" />
                     <role key="street" />
                   </roles>
                 </item>
               </presets>"#,
        );
        let item = &catalog.items[0];
        let stop_tags = tags(&[("public_transport", "stop_position")]);
        let way_tags = tags(&[("highway", "residential")]);
        let relation_tags = tags(&[("type", "route")]);
        let stop = PresetSelection {
            kind: PresetKind::Node,
            id: 1,
            tags: &stop_tags,
        };
        let way = PresetSelection {
            kind: PresetKind::Way,
            id: 2,
            tags: &way_tags,
        };
        let relation = PresetSelection {
            kind: PresetKind::Relation,
            id: 3,
            tags: &relation_tags,
        };
        // The relation type matches the relation itself.
        assert!(item.applies_to_selection(&[relation]));
        // A member matching a role expression keeps the preset available even
        // though the node's type is not accepted, so a new relation can be
        // created from it.
        assert!(item.applies_to_selection(&[stop]));
        // A mixed selection only needs one matching member.
        assert!(item.applies_to_selection(&[way, stop]));
        // A role without a member expression does not count.
        assert!(!item.applies_to_selection(&[way]));
        // A preset without roles has no exception.
        let plain = PresetCatalog::parse(
            r#"<presets><item name="Node" type="node" /></presets>"#,
        );
        assert!(plain.items[0].applies_to_selection(&[stop]));
        assert!(!plain.items[0].applies_to_selection(&[way]));
    }

    /// A translator over a fixed catalog, for the localization tests.
    struct TestTranslator {
        entries: HashMap<String, String>,
        locale: Option<String>,
    }

    impl TestTranslator {
        fn new(locale: Option<&str>, entries: &[(&str, &str)]) -> Self {
            Self {
                entries: entries
                    .iter()
                    .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
                    .collect(),
                locale: locale.map(str::to_owned),
            }
        }
    }

    impl PresetTranslator for TestTranslator {
        fn locale(&self) -> Option<&str> {
            self.locale.as_deref()
        }

        fn translate(&self, text: &str) -> String {
            self.entries
                .get(text)
                .cloned()
                .unwrap_or_else(|| text.to_owned())
        }

        fn translate_context(&self, context: &str, text: &str) -> String {
            let key = preset_context_key(context, text);
            self.entries
                .get(&key)
                .cloned()
                .unwrap_or_else(|| text.to_owned())
        }
    }

    #[test]
    fn context_keys_and_fixed_strings_follow_josm() {
        assert_eq!(
            preset_context_key("Highway", "Residential"),
            "_:Highway\nResidential"
        );
        assert_eq!(fix_preset_string("Doctor's Office"), "Doctor''s Office");
        assert_eq!(fix_preset_string("no quotes"), "no quotes");
    }

    #[test]
    fn localized_names_use_the_context_without_a_plain_fallback() {
        let catalog = PresetCatalog::parse(
            r#"<presets><group name="Highway" name_context="group"><item name="Residential" name_context="Highway" /></group></presets>"#,
        );
        let item = &catalog.items[0];
        let de = TestTranslator::new(
            Some("de"),
            &[
                ("_:Highway\nResidential", "Wohngebiet"),
                ("_:group\nHighway", "Straßen"),
                ("Residential", "Nur ohne Kontext"),
            ],
        );
        assert_eq!(item.localized_name(&de), "Wohngebiet");
        assert_eq!(
            catalog.localized_group_path(&item.group, &de),
            "Straßen"
        );
        // The plain key is not a fallback for a contextual lookup.
        let only_plain = TestTranslator::new(Some("de"), &[("Residential", "Wohngebiet")]);
        assert_eq!(item.localized_name(&only_plain), "Residential");
        // English keeps the source text.
        assert_eq!(item.localized_name(&NoTranslation), "Residential");
    }

    #[test]
    fn locale_prefixed_attributes_override_names_labels_and_values() {
        let catalog = PresetCatalog::parse(
            r#"<presets>
                 <item name="Shop" de.name="Geschäft">
                   <combo key="kind" text="Kind" text_context="shop"
                          values="a,b" display_values="Alpha,Beta"
                          short_descriptions="First,Second" values_context="kind"
                          de.text="Art" de.display_values="A,B" de.short_descriptions="Eins,Zwei" />
                   <combo key="other">
                     <list_entry value="c" display_value="Gamma" short_description="Third"
                                 de.display_value="Gamma (de)" de.short_description="Drei" />
                   </combo>
                 </item>
               </presets>"#,
        );
        let item = &catalog.items[0];
        let de = TestTranslator::new(Some("de"), &[]);
        assert_eq!(item.localized_name(&de), "Geschäft");
        let field = &item.fields[0];
        assert_eq!(field.localized_label(&de), "Art");
        assert_eq!(field.display_value_with("a", &de), "A");
        assert_eq!(field.short_description_with("a", &de), "Eins");
        let other = &item.fields[1];
        assert_eq!(other.display_value_with("c", &de), "Gamma (de)");
        assert_eq!(other.short_description_with("c", &de), "Drei");
        // Without a language the XML attributes do not apply.
        assert_eq!(item.localized_name(&NoTranslation), "Shop");
        assert_eq!(field.localized_label(&NoTranslation), "Kind");
        assert_eq!(field.display_value_with("a", &NoTranslation), "Alpha");
    }

    #[test]
    fn values_no_i18n_never_swaps_the_display_value() {
        let catalog = PresetCatalog::parse(
            r#"<presets><item name="X">
                 <combo key="k" values="yes,no" display_values="Yes,No" values_no_i18n="true" />
               </item></presets>"#,
        );
        let field = &catalog.items[0].fields[0];
        let de = TestTranslator::new(Some("de"), &[("Yes", "Ja"), ("yes", "ja")]);
        assert_eq!(field.display_value_with("yes", &de), "yes");
        // The label still translates.
        let labeled = PresetCatalog::parse(
            r#"<presets><item name="X"><check key="k" text="Bridge" values_no_i18n="true" /></item></presets>"#,
        );
        let de = TestTranslator::new(Some("de"), &[("Bridge", "Brücke")]);
        assert_eq!(labeled.items[0].fields[0].localized_label(&de), "Brücke");
    }

    #[test]
    fn entries_sort_by_the_localized_display_value() {
        let catalog = PresetCatalog::parse(
            r#"<presets><item name="X">
                 <combo key="k" values="a,b" display_values="Apple,Banana" />
               </item></presets>"#,
        );
        let field = &catalog.items[0].fields[0];
        // English order: Apple, Banana.
        let english: Vec<String> = field
            .entries_for_display(&NoTranslation, true)
            .iter()
            .map(|entry| entry.value.clone())
            .collect();
        assert_eq!(english, vec!["a", "b"]);
        // German: Apfel, Banane - still a, b; make b sort first.
        let de = TestTranslator::new(Some("de"), &[("Apple", "Zitrone"), ("Banana", "Ananas")]);
        let german: Vec<String> = field
            .entries_for_display(&de, true)
            .iter()
            .map(|entry| entry.value.clone())
            .collect();
        assert_eq!(german, vec!["b", "a"]);
        // With sorting off the document order is kept.
        let unsorted: Vec<String> = field
            .entries_for_display(&de, false)
            .iter()
            .map(|entry| entry.value.clone())
            .collect();
        assert_eq!(unsorted, vec!["a", "b"]);
    }

    #[test]
    fn ranked_search_uses_localized_names_and_values() {
        let catalog = PresetCatalog::parse(
            r#"<presets>
                 <item name="Restaurant" type="node"><key key="amenity" value="restaurant" /></item>
                 <item name="Bench" type="node"><key key="amenity" value="bench" /></item>
               </presets>"#,
        );
        let de = TestTranslator::new(
            Some("de"),
            &[
                ("Restaurant", "Gaststätte"),
                ("Bench", "Sitzbank"),
            ],
        );
        let favorites = HashMap::new();
        let names: Vec<&str> = catalog
            .ranked_search_with("sitzbank", false, &favorites, &de)
            .iter()
            .map(|result| result.item.name.as_str())
            .collect();
        assert_eq!(names, vec!["Bench"]);
        // The English name still matches too: JOSM matches the localized set,
        // and the plain name is not part of it once translated.
        assert!(catalog
            .ranked_search_with("gaststätte", false, &favorites, &de)
            .iter()
            .any(|result| result.item.name == "Restaurant"));
        assert!(catalog
            .ranked_search("gaststätte", false, &favorites)
            .is_empty());
    }

    #[test]
    fn localname_prefers_language_specific_name_tags() {
        let catalog = PresetCatalog::parse(
            r#"<presets><item name="X" type="node" name_template="{special:localname}" /></presets>"#,
        );
        let mut data = DataSet::default();
        add_node(&mut data, 1, &[("name", "English"), ("name:de", "Deutsch")]);
        let template = catalog.items[0].name_template.clone().unwrap();
        let context = TemplatePrimitives::from_dataset(&data, Primitive::Node(1), 10);
        assert_eq!(template.render_context(&context), "English");
        let context = context.with_name_prefixes(&["name:de".to_owned()]);
        assert_eq!(template.render_context(&context), "Deutsch");
        // An absent language tag falls back to name.
        let context = context.with_name_prefixes(&["name:ja".to_owned()]);
        assert_eq!(template.render_context(&context), "English");
    }

    #[test]
    fn translatable_strings_cover_names_fields_values_roles_and_links() {
        let catalog = PresetCatalog::parse(
            r#"<presets>
                 <group name="G" name_context="group">
                   <item name="I">
                     <text key="t" text="Label" />
                     <combo key="c" values="v1,v2" display_values="One,Two"
                            short_descriptions="S1,S2" values_context="ctx" />
                     <combo key="raw" values="r" display_values="R" values_no_i18n="true" />
                     <roles><role key="outer" text="Outer" /></roles>
                     <preset_link preset_name="I" text="Also" text_context="link" />
                     <link href="https://example.org" text="Help" text_context="help" />
                   </item>
                 </group>
               </presets>"#,
        );
        let keys = catalog.translatable_strings();
        let has = |context: Option<&str>, text: &str, fixed: bool| {
            keys.contains(&PresetTextKey {
                context: context.map(str::to_owned),
                text: text.to_owned(),
                fixed,
            })
        };
        assert!(has(Some("group"), "G", true));
        assert!(has(None, "I", true));
        assert!(has(None, "Label", true));
        assert!(has(Some("ctx"), "One", false));
        assert!(has(None, "S1", false));
        assert!(has(None, "Outer", true));
        assert!(has(Some("link"), "Also", true));
        assert!(has(Some("help"), "Help", true));
        // values_no_i18n fields never look up their values.
        assert!(!has(None, "R", false));
        assert!(!has(None, "r", false));
    }

    #[test]
    fn preset_link_and_help_link_localize_with_overrides() {
        let catalog = PresetCatalog::parse(
            r#"<presets><item name="X">
                 <preset_link preset_name="Y" text="Edit also" text_context="ctx" de.text="Auch bearbeiten" />
                 <link href="https://example.org/en" text="Help" de.text="Hilfe" de.href="https://example.org/de" />
               </item></presets>"#,
        );
        let item = &catalog.items[0];
        let de = TestTranslator::new(Some("de"), &[]);
        assert_eq!(item.preset_links[0].localized_text(&de), "Auch bearbeiten");
        assert_eq!(
            item.localized_link(0, &de).as_deref(),
            Some("https://example.org/de")
        );
        assert_eq!(
            item.localized_link(0, &NoTranslation).as_deref(),
            Some("https://example.org/en")
        );
    }

    #[test]
    fn roles_localize_their_text_and_keep_the_key_when_it_differs() {
        let catalog = PresetCatalog::parse(
            r#"<presets><item name="X"><roles>
                 <role key="outer" text="Outer" text_context="role" de.text="Außen" />
                 <role key="inner" text="inner" />
               </roles></item></presets>"#,
        );
        let de = TestTranslator::new(Some("de"), &[]);
        assert_eq!(catalog.items[0].roles[0].localized_label(&de), "Außen (outer)");
        assert_eq!(catalog.items[0].roles[1].localized_label(&de), "inner");
    }
}
