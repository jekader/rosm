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

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use crate::model::Tags;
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
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PresetKind {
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
}

impl PresetListEntry {
    pub fn label(&self) -> &str {
        if self.display_value.is_empty() {
            &self.value
        } else {
            &self.display_value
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
    /// The combo/multiselect choices with their display text, description,
    /// icon and per-entry regions.
    pub list_entries: Vec<PresetListEntry>,
    /// `text_context="…"`: translation context of the label, for later
    /// localization.
    pub text_context: Option<String>,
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
        // JOSM never translates a values_no_i18n field: the tag value is shown.
        if self.values_no_i18n {
            return value.to_owned();
        }
        if let Some(entry) = self.list_entries.iter().find(|entry| entry.value == value) {
            return entry.label().to_owned();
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
                .cloned()
                .unwrap_or_else(|| value.to_owned()),
            _ => value.to_owned(),
        }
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
}

/// One expected relation member role of a preset (`<role>`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PresetRole {
    /// The role value written into the relation.
    pub key: String,
    /// The human-readable label; falls back to `key`.
    pub text: String,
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

impl PresetItem {
    /// `Name (Group)` - the label used in the preset list.
    pub fn label(&self) -> String {
        if self.group.is_empty() {
            self.name.clone()
        } else {
            format!("{} ({})", self.name, self.group)
        }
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
        let mut values = HashMap::new();
        let mut fields = Vec::new();
        for field in &self.fields {
            field.keyed_fields(&mut fields);
        }
        for field in fields {
            let value = initial_field_value(
                field,
                tags,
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

/// One field's initial value, following JOSM `Text.addToPanel` /
/// `ComboMultiSelect.getInitialValue`.
fn initial_field_value(
    field: &PresetField,
    tags: Option<&Tags>,
    last_values: &HashMap<String, String>,
    preset_initially_matches: bool,
    fill_default: bool,
    auto_increment_selected: i32,
) -> String {
    let existing = tags.and_then(|tags| tags.get(&field.key));
    if let Some(value) = existing {
        return value.to_owned();
    }
    let had_keys = tags.is_some_and(|tags| !tags.is_empty());
    match &field.kind {
        FieldKind::Text { default }
        | FieldKind::Combo { default, .. }
        | FieldKind::MultiSelect { default, .. } => {
            if !had_keys || fill_default || field.use_last_as_default.is_force() {
                if !field.auto_increment.is_empty()
                    && auto_increment_selected != 0
                    && field.auto_increment.contains(&auto_increment_selected)
                    && let Some(last) = last_values.get(&field.key)
                    && let Ok(number) = last.parse::<i64>()
                {
                    return (number + i64::from(auto_increment_selected)).to_string();
                }
                if !preset_initially_matches
                    && field.use_last_as_default.is_use()
                    && let Some(last) = last_values.get(&field.key)
                {
                    return last.clone();
                }
                default.clone().unwrap_or_default()
            } else {
                String::new()
            }
        }
        FieldKind::Check {
            default,
            value_on,
            value_off,
            ..
        } => {
            // JOSM shows a default-off check in the NOT_SELECTED state, which
            // writes `value_off`; without a default the state is UNSET.
            if (!had_keys || fill_default)
                && let Some(on) = default
            {
                return if *on {
                    value_on.clone()
                } else {
                    value_off.clone()
                };
            }
            String::new()
        }
        FieldKind::CheckGroup { .. }
        | FieldKind::Space
        | FieldKind::Label { .. }
        | FieldKind::Optional { .. } => String::new(),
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
        catalog.walk(&root, &chunks, &mut group_path, 0);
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
                    for mut item in parsed.items {
                        let id = item.id();
                        if let Some(index) = known_ids.get(&id).copied() {
                            if item.overrides {
                                self.items[index] = item;
                                source.notes.push(format!("overrides {id}"));
                                added += 1;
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
                        self.items.push(item);
                        added += 1;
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

    fn walk(
        &mut self,
        node: &XmlNode,
        chunks: &HashMap<String, XmlNode>,
        group_path: &mut Vec<String>,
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
                    group_path.push(name);
                    self.walk(child, chunks, group_path, depth + 1);
                    group_path.pop();
                }
                "item" => {
                    if let Some(item) = self.parse_item(child, chunks, group_path, depth) {
                        self.items.push(item);
                    }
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
        let mut item = PresetItem {
            name,
            group: group_path.join(" / "),
            icon: node.attr("icon").map(str::to_owned),
            regions: split_regions(node.attr("regions")),
            exclude_regions: node.attr("exclude_regions") == Some("true"),
            match_expression,
            match_query,
            overrides: node.attr("override") == Some("true"),
            name_context: node.attr("name_context").map(str::to_owned),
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
                        });
                    }
                }
                "link" => {
                    if let Some(wiki) = part.attr("wiki") {
                        item.links.push(wiki.to_owned());
                    }
                }
                other => self.skip(other),
            }
        }
    }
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
    Some(PresetRole {
        key,
        text,
        types,
        regexp: node.attr("regexp") == Some("true"),
        required: node.attr("requisite") == Some("required"),
        count: node.attr("count").and_then(|count| count.parse().ok()),
        member_expression: node.attr("member_expression").map(str::to_owned),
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
fn alphanum_cmp(a: &str, b: &str) -> std::cmp::Ordering {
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
                    value,
                });
            }
            "reference" => {
                if let Some(reference) = child.attr("ref")
                    && let Some(chunk) = chunks.get(reference)
                {
                    collect_list_entries(chunk, chunks, depth + 1, out);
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
    // `<list_entry>` children are the full form; when any is present JOSM
    // ignores the values/display_values attributes.
    let mut entries: Vec<PresetListEntry> = Vec::new();
    collect_list_entries(node, chunks, 0, &mut entries);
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
                value,
                ..PresetListEntry::default()
            });
        }
    }
    let values_sort = boolean_attr(node, "values_sort", true);
    if values_sort {
        // JOSM sorts by the display value (the raw value for
        // values_no_i18n) before the combo/multiselect model drops
        // duplicates.
        let no_i18n = boolean_attr(node, "values_no_i18n", false);
        let label = |entry: &PresetListEntry| {
            if no_i18n {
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
        key,
        label,
        kind,
        match_mode: MatchMode::parse(node.attr("match").unwrap_or(""), default_mode),
        regions: split_regions(node.attr("regions")),
        exclude_regions: node.attr("exclude_regions") == Some("true"),
        list_entries: entries,
        text_context: node.attr("text_context").map(str::to_owned),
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
        values_no_i18n: boolean_attr(node, "values_no_i18n", false),
        rows: node
            .attr("rows")
            .and_then(|rows| rows.trim().parse().ok())
            .unwrap_or(0),
        normalize: boolean_attr(node, "normalize", true),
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
        // Top-level menu separators have no tagging meaning and are recorded.
        assert!(catalog.skipped.iter().any(|(name, count)| name == "separator" && *count > 0));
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
}
