//! Port of `org.openstreetmap.josm.data.validation.tests.TagChecker`.
//!
//! The check has two halves: the preset-independent key/value hygiene checks
//! (non-printing characters, key/value length, white space, unusual Unicode,
//! empty values and the multipolygon area-tag rules) and the preset-driven
//! spelling/region checks. JOSM loads `defaultpresets.xml` into the GUI, so
//! this port reads the same file with the core [`PresetCatalog`] and mirrors
//! the GUI behaviour, including the region-specific list entries that need the
//! embedded territory boundaries.
//!
//! `validator.other` is off by default like JOSM's GUI, so the Other-severity
//! findings (unknown preset key/value, FIXME tags) are only produced for a
//! caller that enables them.

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use rosm_core::model::{DataSet, Tags};
use rosm_core::preset_xml::PresetCatalog;
use rosm_core::validation::{Primitive, Severity, ValidationError};

const TEST_NAME: &str = "Tag checker";
const MULTIPOLYGON_TAGS: &str = "Multipolygon tags";
const NO_AREA_KEYS: &[&str] = &["name", "area", "ref", "access", "operator"];
const MAX_TAG_LENGTH: usize = 255;
const MAX_LEVENSHTEIN_DISTANCE: usize = 2;

/// The full JOSM preset catalogue the GUI loads, parsed once.
fn catalog() -> &'static PresetCatalog {
    static CATALOG: OnceLock<PresetCatalog> = OnceLock::new();
    CATALOG.get_or_init(|| {
        PresetCatalog::parse(include_str!("../../resources/data/defaultpresets.xml"))
    })
}

/// The validator spell-check/ignore data JOSM reads from
/// `data/validator/ignoretags.cfg` and `data/validator/words.cfg`.
struct TagData {
    starts_with: Vec<String>,
    equals: Vec<String>,
    ends_with: Vec<String>,
    ignored_tags: Vec<(String, String)>,
    often_used: HashMap<String, HashSet<String>>,
    /// Harmonized misspelled key -> correctly spelled key.
    key_fixes: HashMap<String, String>,
    /// Keys whose preset values are all numeric (no Levenshtein suggestions).
    numeric_keys: HashSet<String>,
}

fn tag_data() -> &'static TagData {
    static DATA: OnceLock<TagData> = OnceLock::new();
    DATA.get_or_init(|| {
        let mut data = TagData {
            starts_with: Vec::new(),
            equals: Vec::new(),
            ends_with: Vec::new(),
            ignored_tags: Vec::new(),
            often_used: HashMap::new(),
            key_fixes: HashMap::new(),
            numeric_keys: HashSet::new(),
        };
        for line in include_str!("../../resources/data/validator/ignoretags.cfg").lines() {
            let line = line.trim();
            if line.len() < 4 || line.starts_with('#') {
                continue;
            }
            let (kind, rest) = line.split_at(2);
            match kind {
                "S:" => data.starts_with.push(rest.to_owned()),
                "E:" => {
                    data.equals.push(rest.to_owned());
                    add_key_fix(&mut data.key_fixes, rest);
                }
                "F:" => data.ends_with.push(rest.to_owned()),
                "K:" => {
                    if let Some((key, value)) = rest.split_once('=') {
                        data.ignored_tags
                            .push((key.to_owned(), value.to_owned()));
                        data.often_used
                            .entry(key.to_owned())
                            .or_default()
                            .insert(value.to_owned());
                        add_key_fix(&mut data.key_fixes, key);
                    }
                }
                _ => {}
            }
        }
        let mut ok_value: Option<String> = None;
        for line in include_str!("../../resources/data/validator/words.cfg").lines() {
            let line = line.trim_end_matches(['\r', '\n']);
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some(value) = line.strip_prefix('+') {
                ok_value = Some(value.to_owned());
            } else if let Some(bad) = line.strip_prefix('-')
                && let Some(ok) = &ok_value
            {
                let harmonized = harmonize_key(bad);
                if *ok != harmonized {
                    data.key_fixes.insert(harmonized, ok.clone());
                }
            }
        }
        for (key, values) in preset_index() {
            if !values.is_empty() && values.iter().all(|value| is_numeric(value)) {
                data.numeric_keys.insert(key.clone());
            }
        }
        data
    })
}

fn add_key_fix(fixes: &mut HashMap<String, String>, key: &str) {
    let harmonized = harmonize_key(key);
    if harmonized != key {
        fixes.insert(harmonized, key.to_owned());
    }
}

fn is_numeric(value: &str) -> bool {
    value.parse::<f64>().is_ok()
}

impl TagData {
    fn is_key_ignored(&self, key: &str) -> bool {
        self.equals.iter().any(|value| value == key)
            || self.starts_with.iter().any(|prefix| key.starts_with(prefix))
            || self.ends_with.iter().any(|suffix| key.ends_with(suffix))
    }

    fn is_tag_ignored(&self, key: &str, value: &str) -> bool {
        self.is_key_ignored(key)
            || self
                .ignored_tags
                .iter()
                .any(|(ignored_key, ignored_value)| ignored_key == key && ignored_value == value)
    }
}

/// Presets indexed by a tag key they *require*, so a primitive only checks
/// the presets its own tags can possibly match. `JOSM`'s `<key>` without
/// `match="none"` is only a positive condition, but `key!`/`key_value!` veto
/// the preset when the key is absent, which makes the key a safe index key.
struct RegionIndex {
    by_key: HashMap<&'static str, Vec<u32>>,
    /// Presets without a required key (only 30 of the 914 in `defaultpresets.xml`).
    generic: Vec<u32>,
}

fn required_preset_key(item: &'static rosm_core::preset_xml::PresetItem) -> Option<&'static str> {
    use rosm_core::preset_xml::{MatchMode, PresetCondition};
    item.conditions.iter().find_map(|condition| {
        let (key, mode) = match condition {
            PresetCondition::Key { key, mode, .. } | PresetCondition::Field { key, mode, .. } => {
                (key, *mode)
            }
            // A check group is only ever a positive match, never a veto, so
            // it cannot be used as a required-key index entry.
            PresetCondition::AnyOf(_) => return None,
        };
        matches!(mode, MatchMode::KeyRequired | MatchMode::KeyValueRequired).then_some(key.as_str())
    })
}

fn region_index() -> &'static RegionIndex {
    static INDEX: OnceLock<RegionIndex> = OnceLock::new();
    INDEX.get_or_init(|| {
        let mut index = RegionIndex {
            by_key: HashMap::new(),
            generic: Vec::new(),
        };
        for (slot, item) in catalog().items.iter().enumerate() {
            match required_preset_key(item) {
                Some(key) => index
                    .by_key
                    .entry(key)
                    .or_default()
                    .push(slot as u32),
                None => index.generic.push(slot as u32),
            }
        }
        index
    })
}

/// Every key a preset knows, with all values it offers (possibly none).
fn preset_index() -> &'static HashMap<String, HashSet<String>> {
    static INDEX: OnceLock<HashMap<String, HashSet<String>>> = OnceLock::new();
    INDEX.get_or_init(|| {
        let mut keys: HashMap<String, HashSet<String>> = HashMap::new();
        for item in &catalog().items {
            for (key, value) in &item.fixed_tags {
                keys.entry(key.clone()).or_default().insert(value.clone());
            }
            for field in &item.fields {
                keys.entry(field.key.clone()).or_default();
                keys.get_mut(&field.key)
                    .expect("just inserted")
                    .extend(field.values());
            }
        }
        keys
    })
}

/// Runs the tag checker with JOSM's GUI defaults (`validator.other` off).
pub fn run(data: &DataSet) -> Vec<ValidationError> {
    run_with(data, false)
}

/// Runs the tag checker, optionally reporting the Other-severity findings.
pub fn run_with(data: &DataSet, include_other: bool) -> Vec<ValidationError> {
    let timing = std::env::var_os("ROSM_VALIDATOR_TIMING").is_some();
    let clone_start = std::time::Instant::now();
    let mapcss_data = crate::mapcss::data::DataSet::from_core(data);
    let clone_elapsed = clone_start.elapsed();
    let mut errors = Vec::new();
    let loop_start = std::time::Instant::now();
    for node in data.nodes.values().filter(|node| !node.deleted) {
        check_primitive(
            data,
            &mapcss_data,
            Primitive::Node(node.id),
            &node.tags,
            include_other,
            &mut errors,
        );
    }
    for way in data.ways.values().filter(|way| !way.deleted) {
        check_primitive(
            data,
            &mapcss_data,
            Primitive::Way(way.id),
            &way.tags,
            include_other,
            &mut errors,
        );
    }
    for relation in data.relations.values().filter(|relation| !relation.deleted) {
        check_primitive(
            data,
            &mapcss_data,
            Primitive::Relation(relation.id),
            &relation.tags,
            include_other,
            &mut errors,
        );
    }
    if timing {
        eprintln!(
            "tag_checker clone {:.1} ms, loop {:.1} ms",
            clone_elapsed.as_secs_f64() * 1000.0,
            loop_start.elapsed().as_secs_f64() * 1000.0,
        );
    }
    errors
}

fn error(
    message: String,
    description: Option<String>,
    severity: Severity,
    primitives: Vec<Primitive>,
) -> ValidationError {
    ValidationError {
        test: TEST_NAME,
        message,
        description,
        severity,
        primitives,
        fixes: Vec::new(),
    }
}

fn check_primitive(
    data: &DataSet,
    _mapcss_data: &crate::mapcss::data::DataSet,
    prim: Primitive,
    tags: &Tags,
    include_other: bool,
    errors: &mut Vec<ValidationError>,
) {
    if !rosm_core::validation::is_tagged(tags) {
        return;
    }
    // JOSM's MultiMap<OsmPrimitive, String>: at most one error per category
    // per primitive.
    let mut categories: Vec<&'static str> = Vec::new();
    for (key, value) in tags.iter() {
        check_key_simple(prim, key, &mut categories, errors);
        check_value_simple(prim, key, value, include_other, &mut categories, errors);
        check_value_complex(
            prim,
            tags,
            key,
            value,
            include_other,
            &mut categories,
            errors,
        );
        if include_other && is_fixme(key, value) && !categories.contains(&"FIXME") {
            errors.push(error(
                "fixme".to_owned(),
                None,
                Severity::Other,
                vec![prim],
            ));
            categories.push("FIXME");
        }
    }
    if let Primitive::Relation(id) = prim
        && tags.get("type") == Some("multipolygon")
    {
        check_multipolygon_tags(data, id, tags, errors);
    }
    check_regions(data, prim, tags, errors);
}

// ---------------------------------------------------------------------------
// Key checks
// ---------------------------------------------------------------------------

fn check_key_simple(
    prim: Primitive,
    key: &str,
    categories: &mut Vec<&'static str>,
    errors: &mut Vec<ValidationError>,
) {
    if contains_unwanted_non_printing_control_character(key) && !categories.contains(&"ICK") {
        errors.push(error(
            "Tag key contains non-printing character".to_owned(),
            Some(format!("Tag '{key}' invalid.")),
            Severity::Warning,
            vec![prim],
        ));
        categories.push("ICK");
    }
    let code_points = key.chars().count();
    if code_points > MAX_TAG_LENGTH && !categories.contains(&"LK") {
        errors.push(error(
            format!("Tag key longer than {MAX_TAG_LENGTH} characters ({code_points} characters)"),
            Some(format!("Tag '{key}' invalid.")),
            Severity::Error,
            vec![prim],
        ));
        categories.push("LK");
    }
    if key.contains(' ') && !categories.contains(&"IPK") {
        errors.push(error(
            "Invalid white space in property key".to_owned(),
            Some(format!("Tag '{key}' invalid.")),
            Severity::Warning,
            vec![prim],
        ));
        categories.push("IPK");
    }
}

// ---------------------------------------------------------------------------
// Value checks
// ---------------------------------------------------------------------------

fn check_value_simple(
    prim: Primitive,
    key: &str,
    value: &str,
    include_other: bool,
    categories: &mut Vec<&'static str>,
    errors: &mut Vec<ValidationError>,
) {
    if contains_unwanted_non_printing_control_character(value) && !categories.contains(&"ICV") {
        errors.push(error(
            "Tag value contains non-printing (usually invisible) character".to_owned(),
            Some(format!("Tag '{key}' invalid.")),
            Severity::Warning,
            vec![prim],
        ));
        categories.push("ICV");
    }
    if let Some(character) = unusual_unicode_character(key, value)
        && !categories.contains(&"UUCV")
    {
        errors.push(error(
            format!("Tag value contains unusual Unicode character U+{character:04X}"),
            Some(format!("Tag '{key}' invalid.")),
            Severity::Warning,
            vec![prim],
        ));
        categories.push("UUCV");
    }
    let code_points = value.chars().count();
    if code_points > MAX_TAG_LENGTH && !categories.contains(&"LV") {
        errors.push(error(
            format!("Tag value longer than {MAX_TAG_LENGTH} characters ({code_points} characters)"),
            Some(format!("Tag '{key}' invalid.")),
            Severity::Error,
            vec![prim],
        ));
        categories.push("LV");
    }
    if value.trim().is_empty() && !categories.contains(&"EV") {
        errors.push(error(
            "Tags with empty values".to_owned(),
            Some(format!("Tag '{key}' invalid.")),
            Severity::Warning,
            vec![prim],
        ));
        categories.push("EV");
    }
    const SPACE: &str = "SPACE";
    if (value.starts_with(' ') || value.ends_with(' ')) && !categories.contains(&SPACE) {
        errors.push(error(
            "Property values start or end with white space".to_owned(),
            Some(format!("Tag '{key}' invalid.")),
            Severity::Warning,
            vec![prim],
        ));
        categories.push(SPACE);
    }
    if value.contains("  ") && !categories.contains(&SPACE) {
        errors.push(error(
            "Property values contain multiple white spaces".to_owned(),
            Some(format!("Tag '{key}' invalid.")),
            Severity::Warning,
            vec![prim],
        ));
        categories.push(SPACE);
    }
    if include_other && value != unescape_html(value) && !categories.contains(&"HTML") {
        errors.push(error(
            "Property values contain HTML entity".to_owned(),
            Some(format!("Tag '{key}' invalid.")),
            Severity::Other,
            vec![prim],
        ));
        categories.push("HTML");
    }
}

fn is_fixme(key: &str, value: &str) -> bool {
    let key_lower = key.to_lowercase();
    let value_lower = value.to_lowercase();
    key_lower.contains("fixme")
        || key.contains("todo")
        || value_lower.contains("fixme")
        || value.contains("check and delete")
}

/// `harmonizeKey`: lowercase, `-`/`:`/space to `_`, strip `-_;:,`.
fn harmonize_key(key: &str) -> String {
    key.to_lowercase()
        .replace(['-', ':', ' '], "_")
        .trim_matches(['-', '_', ';', ':', ','])
        .to_string()
}

/// `harmonizeValue`: lowercase, `-`/space to `_`, strip `-_;:,`.
fn harmonize_value(value: &str) -> String {
    value
        .to_lowercase()
        .replace(['-', ' '], "_")
        .trim_matches(['-', '_', ';', ':', ','])
        .to_string()
}

fn check_value_complex(
    prim: Primitive,
    tags: &Tags,
    key: &str,
    value: &str,
    include_other: bool,
    categories: &mut Vec<&'static str>,
    errors: &mut Vec<ValidationError>,
) {
    if value.is_empty() || check_values_ignored(key, value) {
        return;
    }
    let presets = preset_index();
    if !presets.contains_key(key) {
        let data = tag_data();
        let harmonized = harmonize_key(key);
        let fixed = if presets.contains_key(&harmonized) {
            Some(harmonized.clone())
        } else {
            data.key_fixes.get(&harmonized).cloned()
        };
        if let Some(fixed_key) = fixed.filter(|fixed| *fixed != key) {
            errors.push(error(
                "Misspelled property key".to_owned(),
                Some(format!("Key '{key}' looks like '{fixed_key}'.")),
                Severity::Warning,
                vec![prim],
            ));
            categories.push("WPK");
        } else if include_other {
            errors.push(error(
                "Presets do not contain property key".to_owned(),
                Some(format!("Key '{key}' not in presets.")),
                Severity::Other,
                vec![prim],
            ));
            categories.push("UPK");
        }
        return;
    }
    let Some(preset_values) = presets.get(key) else {
        return;
    };
    if preset_values.is_empty() || preset_values.contains(value) {
        return;
    }
    let data = tag_data();
    if data.numeric_keys.contains(key) {
        return;
    }
    let harmonized = harmonize_value(value);
    if harmonized.is_empty() {
        return;
    }
    let empty = HashSet::new();
    let used = data.often_used.get(key).unwrap_or(&empty);
    if preset_values.contains(&harmonized) || used.contains(&harmonized) {
        errors.push(error(
            "Unknown property value".to_owned(),
            Some(format!(
                "Value '{value}' for key '{key}' is unknown, maybe '{harmonized}' is meant?"
            )),
            Severity::Warning,
            vec![prim],
        ));
        categories.push("WPV");
        return;
    }
    let mut max_preset_len = 0;
    let mut fix_values: Vec<String> = Vec::new();
    let mut min_distance = MAX_LEVENSHTEIN_DISTANCE + 1;
    for possible in preset_values.iter().chain(used.iter()) {
        if possible.is_empty() {
            continue;
        }
        max_preset_len = max_preset_len.max(possible.chars().count());
        if harmonized.chars().count() < 3
            && possible.chars().count() >= harmonized.chars().count() + MAX_LEVENSHTEIN_DISTANCE
        {
            continue;
        }
        let distance = levenshtein(possible, &harmonized);
        if distance >= harmonized.chars().count() {
            continue;
        }
        if distance < min_distance {
            min_distance = distance;
            fix_values.clear();
            fix_values.push(possible.clone());
        } else if distance == min_distance {
            fix_values.push(possible.clone());
        }
    }
    let mut suggested = false;
    if min_distance <= MAX_LEVENSHTEIN_DISTANCE
        && max_preset_len > MAX_LEVENSHTEIN_DISTANCE
        && !fix_values.is_empty()
        && (harmonized.chars().count() > 3 || min_distance < MAX_LEVENSHTEIN_DISTANCE)
    {
        // `TagChecker.filterDeprecatedTags`: do not suggest a value that the
        // deprecated MapCSS rules would immediately flag again.
        fix_values.retain(|candidate| !is_deprecated_value(key, candidate));
        fix_values.sort();
        fix_values.dedup();
        if !fix_values.is_empty() {
            suggested = true;
            if fix_values.len() < 2 {
                let fixed = fix_values.remove(0);
                errors.push(error(
                    "Unknown property value".to_owned(),
                    Some(format!(
                        "Value '{value}' for key '{key}' is unknown, maybe '{fixed}' is meant?"
                    )),
                    Severity::Warning,
                    vec![prim],
                ));
            } else {
                errors.push(error(
                    "Unknown property value".to_owned(),
                    Some(format!(
                        "Value '{value}' for key '{key}' is unknown, maybe one of {fix_values:?} is meant?"
                    )),
                    Severity::Warning,
                    vec![prim],
                ));
            }
            categories.push("WPV");
        }
    }
    if !suggested && include_other {
        errors.push(error(
            "Presets do not contain property value".to_owned(),
            Some(format!("Value '{value}' for key '{key}' not in presets.")),
            Severity::Other,
            vec![prim],
        ));
        categories.push("UPV");
    }
    let _ = tags;
}

/// Whether the deprecated MapCSS rules would flag `key=value` on a fresh
/// primitive, JOSM's `TagChecker.filterDeprecatedTags` guard.
fn is_deprecated_value(key: &str, value: &str) -> bool {
    use crate::mapcss::checker;
    let mut data = DataSet::default();
    let mut node = rosm_core::model::Node::new(1, 0.0, 0.0);
    node.tags.put(key, value);
    data.nodes.insert(1, node);
    let disabled: std::collections::BTreeSet<String> = checker::STYLESHEETS
        .iter()
        .filter(|(id, _)| *id != "deprecated")
        .map(|(id, _)| (*id).to_owned())
        .collect();
    !checker::run_with(&data, &disabled).is_empty()
}

/// `TagChecker.isTagIgnored`: ignored keys, keys without preset values and
/// explicit `K:key=value` entries skip the preset spelling checks.
fn check_values_ignored(key: &str, value: &str) -> bool {
    let data = tag_data();
    if data.is_key_ignored(key) {
        return true;
    }
    if preset_index()
        .get(key)
        .is_some_and(|values| values.is_empty())
    {
        return true;
    }
    data.is_tag_ignored(key, value) && !preset_index().get(key).is_some_and(|v| v.contains(value))
}

/// `Utils.getLevenshteinDistance` (code points).
fn levenshtein(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut previous: Vec<usize> = (0..=b.len()).collect();
    let mut current = vec![0; b.len() + 1];
    for (i, ca) in a.iter().enumerate() {
        current[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let cost = usize::from(ca != cb);
            current[j + 1] = (previous[j + 1] + 1)
                .min(current[j] + 1)
                .min(previous[j] + cost);
        }
        std::mem::swap(&mut previous, &mut current);
    }
    previous[b.len()]
}

/// Decodes the XML entities the tag checker treats as an HTML entity in a
/// value (`Utils.unescape`).
fn unescape_html(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut rest = value;
    while let Some(index) = rest.find('&') {
        out.push_str(&rest[..index]);
        let after = &rest[index..];
        let Some(end) = after.find(';') else {
            out.push_str(after);
            return out;
        };
        let entity = &after[1..end];
        let decoded = match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ => entity
                .strip_prefix('#')
                .and_then(|number| {
                    if let Some(hex) = number.strip_prefix(['x', 'X']) {
                        u32::from_str_radix(hex, 16).ok()
                    } else {
                        number.parse().ok()
                    }
                })
                .and_then(char::from_u32),
        };
        match decoded {
            Some(character) => {
                out.push(character);
                rest = &after[end + 1..];
            }
            None => {
                out.push('&');
                rest = &after[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

// ---------------------------------------------------------------------------
// Non-printing and unusual characters
// ---------------------------------------------------------------------------

fn is_ascii_control_char(c: char) -> bool {
    (c as u32) < 0x20 || c == '\u{7F}'
}

fn is_newline_char(c: char) -> bool {
    c == '\n' || c == '\r'
}

fn is_joining_char(c: char) -> bool {
    c == '\u{200C}' || c == '\u{200D}'
}

fn is_bidi_control_char(c: char) -> bool {
    matches!(c as u32, 0x200E..=0x200F | 0x202A..=0x202E)
}

fn contains_unwanted_non_printing_control_character(text: &str) -> bool {
    if text.is_empty() {
        return false;
    }
    let first = text.chars().next().unwrap();
    let last = text.chars().last().unwrap();
    is_joining_char(first)
        || is_joining_char(last)
        || text
            .chars()
            .any(|c| (is_ascii_control_char(c) && !is_newline_char(c)) || is_bidi_control_char(c))
}

fn unusual_unicode_character(key: &str, value: &str) -> Option<u32> {
    // Java's `String.chars()` iterates UTF-16 code units, so JOSM never sees
    // a supplementary-plane code point as one; match that (emoji such as
    // U+1F6B2 are two surrogates and therefore not flagged).
    value
        .encode_utf16()
        .map(u32::from)
        .find(|c| is_unusual_unicode_block(key, *c))
}

fn is_unusual_unicode_block(key: &str, c: u32) -> bool {
    is_unusual_phonetic_use(key, c) || is_unusual_bmp_use(c) || is_unusual_smp_use(c)
}

fn is_allowed_phonetic_character(key: &str, c: u32) -> bool {
    matches!(
        c,
        0x0259
            | 0x018F
            | 0x0254
            | 0x0186
            | 0x0257
            | 0x018A
            | 0x025B
            | 0x0190
            | 0x0263
            | 0x0194
            | 0x0268
            | 0x0197
            | 0x0269
            | 0x0196
            | 0x0272
            | 0x019D
            | 0x0273
            | 0x019E
            | 0x0142
            | 0x0294
            | 0x1DBB
            | 0x02B7
    ) || (key.ends_with("ref") && (0x1D2C..=0x1D42).contains(&c))
}

fn is_unusual_phonetic_use(key: &str, c: u32) -> bool {
    let phonetic = matches!(c, 0x0250..=0x02AF | 0x1D00..=0x1D7F | 0x1D80..=0x1DBF);
    !is_allowed_phonetic_character(key, c) && phonetic && !key.ends_with(":pronunciation")
}

fn is_unusual_bmp_use(c: u32) -> bool {
    matches!(
        c,
        0x20D0..=0x20FF
            | 0x2200..=0x22FF
            | 0x2460..=0x24FF
            | 0x2500..=0x257F
            | 0x25A0..=0x25FF
            | 0x2700..=0x27BF
            | 0x2B00..=0x2BFF
            | 0x2C00..=0x2C5F
            | 0x3130..=0x318F
            | 0x3200..=0x32FF
            | 0xA720..=0xA7FF
            | 0xF900..=0xFAFF
            | 0xFB00..=0xFB4F
            | 0xFE00..=0xFE0F
            | 0xFFF0..=0xFFFF
    )
}

fn is_unusual_smp_use(c: u32) -> bool {
    matches!(
        c,
        0x1D100..=0x1D1FF | 0x1F100..=0x1F1FF | 0x1F600..=0x1F64F | 0x1F680..=0x1F6FF
    )
}

// ---------------------------------------------------------------------------
// Multipolygon tags
// ---------------------------------------------------------------------------

fn check_multipolygon_tags(
    data: &DataSet,
    relation_id: i64,
    tags: &Tags,
    errors: &mut Vec<ValidationError>,
) {
    if is_annotated(tags)
        || tags.iter().any(|(key, _)| {
            [
                "abandoned",
                "construction",
                "demolished",
                "disused",
                "planned",
                "razed",
                "removed",
                "was",
            ]
            .iter()
            .any(|prefix| key.starts_with(prefix))
        })
    {
        return;
    }
    if let Some(relation) = data.relation(relation_id) {
        check_outer_ways_of_relation(data, relation, errors);
    }
    let (severity, description) = if has_accepted_primary_tag(tags) {
        return;
    } else if tags.contains_key("surface") {
        (Severity::Other, "only surface tag".to_owned())
    } else {
        let mut filtered: Vec<&str> = tags
            .iter()
            .map(|(key, _)| key)
            .filter(|key| !rosm_core::validation::is_uninteresting_key(key))
            .filter(|key| *key != "type")
            .filter(|key| !NO_AREA_KEYS.contains(key))
            .filter(|key| {
                key.chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == ':' || c == '_')
            })
            .collect();
        filtered.sort_unstable();
        filtered.dedup();
        if filtered.is_empty() {
            (
                Severity::Error,
                "tag describing the area is missing".to_owned(),
            )
        } else {
            (
                Severity::Warning,
                "tag describing the area might be missing".to_owned(),
            )
        }
    };
    errors.push(error(
        MULTIPOLYGON_TAGS.to_owned(),
        Some(description),
        severity,
        vec![Primitive::Relation(relation_id)],
    ));
}

fn check_outer_ways_of_relation(
    data: &DataSet,
    relation: &rosm_core::model::Relation,
    errors: &mut Vec<ValidationError>,
) {
    for (key, value) in relation.tags.iter() {
        if rosm_core::validation::is_uninteresting_key(key) {
            continue;
        }
        let same_outers: Vec<i64> = relation
            .members
            .iter()
            .filter(|member| member.kind == "way" && member.role == "outer")
            .filter_map(|member| data.way(member.id))
            .filter(|way| way.is_closed() && way.tags.get(key) == Some(value))
            .map(|way| way.id)
            .collect();
        if same_outers.is_empty() {
            continue;
        }
        let mut primitives = vec![Primitive::Relation(relation.id)];
        primitives.extend(same_outers.iter().map(|id| Primitive::Way(*id)));
        let mut synthetic = Tags::new();
        synthetic.put(key, value);
        let accepted = has_accepted_primary_tag(&synthetic);
        errors.push(error(
            if accepted {
                "Multipolygon outer way repeats major tag of relation".to_owned()
            } else {
                "Multipolygon outer way repeats tag of relation".to_owned()
            },
            Some(format!("Same tag:'{key}'='{value}'")),
            if accepted {
                Severity::Warning
            } else {
                Severity::Other
            },
            primitives,
        ));
    }
}

fn is_annotated(tags: &Tags) -> bool {
    tags.contains_key("note") || tags.contains_key("fixme") || tags.contains_key("FIXME")
}

fn has_accepted_primary_tag(tags: &Tags) -> bool {
    const PRIMARY: &[&str] = &[
        "landuse",
        "amenity",
        "building",
        "building:part",
        "area:highway",
        "shop",
        "place",
        "boundary",
        "landform",
        "piste:type",
        "sport",
        "golf",
        "landcover",
        "aeroway",
        "office",
        "healthcare",
        "craft",
        "room",
    ];
    if PRIMARY.iter().any(|key| tags.contains_key(key)) {
        return true;
    }
    if tags
        .get("natural")
        .is_some_and(|value| !["tree", "peak", "saddle", "tree_row"].contains(&value))
    {
        return true;
    }
    if tags.get("man_made").is_some_and(|value| {
        !["survey_point", "mast", "flagpole", "manhole", "watertap"].contains(&value)
    }) {
        return true;
    }
    if tags.get("highway").is_some_and(|value| {
        ![
            "crossing",
            "bus_stop",
            "turning_circle",
            "street_lamp",
            "traffic_signals",
            "stop",
            "milestone",
            "mini_roundabout",
            "motorway_junction",
            "passing_place",
            "speed_camera",
            "traffic_mirror",
            "trailhead",
            "turning_loop",
            "toll_gantry",
        ]
        .contains(&value)
    }) {
        return true;
    }
    if tags
        .get("tourism")
        .is_some_and(|value| !["attraction", "artwork"].contains(&value))
    {
        return true;
    }
    if tags
        .get("leisure")
        .is_some_and(|value| !["picnic_table", "slipway", "firepit"].contains(&value))
    {
        return true;
    }
    if tags
        .get("historic")
        .is_some_and(|value| !["wayside_cross", "milestone"].contains(&value))
    {
        return true;
    }
    if tags
        .get("barrier")
        .is_some_and(|value| ["hedge", "retaining_wall"].contains(&value))
        || tags
            .get("public_transport")
            .is_some_and(|value| ["platform", "station"].contains(&value))
        || tags.get("railway") == Some("platform")
        || tags.get("waterway").is_some_and(|value| {
            ["riverbank", "dam", "rapids", "dock", "boatyard", "fuel"].contains(&value)
        })
        || tags
            .get("indoor")
            .is_some_and(|value| ["corridor", "room", "area"].contains(&value))
        || tags.get("power").is_some_and(|value| {
            [
                "substation",
                "generator",
                "plant",
                "switchgear",
                "converter",
                "sub_station",
            ]
            .contains(&value)
        })
    {
        return true;
    }
    if let Some(seamark) = tags.get("seamark:type")
        && ([
            "harbour",
            "fairway",
            "anchorage",
            "landmark",
            "berth",
            "harbour_basin",
            "separation_zone",
        ]
        .contains(&seamark)
            || seamark.ends_with("_area")
            || seamark.ends_with("_zone"))
    {
        return true;
    }
    ["harbour", "flood_prone", "bridge", "ruins", "junction"]
        .iter()
        .any(|key| tags.get(key) == Some("yes"))
}

// ---------------------------------------------------------------------------
// Region-specific presets
// ---------------------------------------------------------------------------

fn to_ref(prim: Primitive) -> crate::osm::PrimitiveRef {
    match prim {
        Primitive::Node(id) => crate::osm::PrimitiveRef::Node(id),
        Primitive::Way(id) => crate::osm::PrimitiveRef::Way(id),
        Primitive::Relation(id) => crate::osm::PrimitiveRef::Relation(id),
    }
}

/// The center of the primitive as `(lat, lon)`, like JOSM's
/// `TagChecker.checkRegions`.
fn center_of(data: &DataSet, prim: Primitive) -> Option<(f64, f64)> {
    crate::territories::primitive_center(data, to_ref(prim))
}

fn in_regions(center: Option<(f64, f64)>, regions: &[String]) -> bool {
    center.is_some_and(|(lat, lon)| crate::territories::lat_lon_in_regions(lat, lon, regions))
}

fn check_regions(
    data: &DataSet,
    prim: Primitive,
    tags: &Tags,
    errors: &mut Vec<ValidationError>,
) {
    let mut candidates: Vec<u32> = region_index().generic.clone();
    for (key, _) in tags.iter() {
        if let Some(list) = region_index().by_key.get(key) {
            candidates.extend_from_slice(list);
        }
    }
    // Restore catalogue order so findings stay deterministic even though the
    // index visits presets by key.
    candidates.sort_unstable();
    candidates.dedup();
    let center = center_of(data, prim);
    let items = &catalog().items;
    for &index in &candidates {
        let preset = &items[index as usize];
        if !preset.matches_tags(tags) {
            continue;
        }
        // JOSM's TaggingPreset.regions() inherits the group's regions; the
        // exclusion flag is the item's own.
        if let Some(regions) = catalog().effective_regions(preset)
            && in_regions(center, regions) == preset.exclude_regions
        {
            errors.push(error(
                "Preset is invalid in this region".to_owned(),
                Some(format!(
                    "Preset {} should not be applied in this region",
                    preset.name
                )),
                Severity::Warning,
                vec![prim],
            ));
        }
        check_preset_field_regions(data, prim, tags, center, preset, &preset.fields, errors);
        for key_region in &preset.key_regions {
            if !key_region.regions_declared {
                continue;
            }
            let Some(value) = tags.get(&key_region.key) else {
                continue;
            };
            if key_region.value.as_deref().is_some_and(|fixed| fixed != value) {
                continue;
            }
            let bad = in_regions(center, &key_region.regions) == key_region.exclude_regions
                && !crate::territories::primitive_in_regions(
                    data,
                    to_ref(prim),
                    &key_region.regions,
                    key_region.exclude_regions,
                );
            if !bad {
                continue;
            }
            match &key_region.value {
                None => errors.push(error(
                    "Key from a preset is invalid in this region".to_owned(),
                    Some(format!(
                        "Preset {} should not have the key {}",
                        preset.name, key_region.key
                    )),
                    Severity::Warning,
                    vec![prim],
                )),
                Some(value) => errors.push(error(
                    "Value from a preset is invalid in this region".to_owned(),
                    Some(format!(
                        "Preset {} should not have the tag {}={}",
                        preset.name, key_region.key, value
                    )),
                    Severity::Warning,
                    vec![prim],
                )),
            }
        }
    }
}

/// JOSM's `TagChecker.tagCheck`: combo/multiselect list entries and checkgroup
/// checks are region-checked too, then the field itself.
fn check_preset_field_regions(
    data: &DataSet,
    prim: Primitive,
    tags: &Tags,
    center: Option<(f64, f64)>,
    preset: &rosm_core::preset_xml::PresetItem,
    fields: &[rosm_core::preset_xml::PresetField],
    errors: &mut Vec<ValidationError>,
) {
    use rosm_core::preset_xml::FieldKind;
    for field in fields {
        match &field.kind {
            FieldKind::CheckGroup { checks, .. } => {
                check_preset_field_regions(data, prim, tags, center, preset, checks, errors);
            }
            FieldKind::Combo { .. } | FieldKind::MultiSelect { .. } => {
                let Some(value) = tags.get(&field.key) else {
                    continue;
                };
                for entry in &field.list_entries {
                    if &entry.value != value || !entry.regions_declared {
                        continue;
                    }
                    let bad = in_regions(center, &entry.regions) == entry.exclude_regions
                        && !crate::territories::primitive_in_regions(
                            data,
                            to_ref(prim),
                            &entry.regions,
                            entry.exclude_regions,
                        );
                    if bad {
                        errors.push(error(
                            "Value from a preset is invalid in this region".to_owned(),
                            Some(format!(
                                "Preset {} should not have the tag {}={}",
                                preset.name, field.key, entry.value
                            )),
                            Severity::Warning,
                            vec![prim],
                        ));
                    }
                }
            }
            _ => {}
        }
        if !field.regions_declared || !tags.contains_key(&field.key) {
            continue;
        }
        let bad = in_regions(center, &field.regions) == field.exclude_regions
            && !crate::territories::primitive_in_regions(
                data,
                to_ref(prim),
                &field.regions,
                field.exclude_regions,
            );
        if bad {
            errors.push(error(
                "Key from a preset is invalid in this region".to_owned(),
                Some(format!(
                    "Preset {} should not have the key {}",
                    preset.name, field.key
                )),
                Severity::Warning,
                vec![prim],
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rosm_core::model::{Node, Relation, Way};

    fn node_with_tags(id: i64, tags: &[(&str, &str)]) -> (DataSet, Primitive) {
        let mut data = DataSet::default();
        let mut node_tags = Tags::new();
        for (key, value) in tags {
            node_tags.put(*key, *value);
        }
        let mut node = Node::new(id, 47.1, 9.5);
        node.tags = node_tags;
        data.nodes.insert(id, node);
        (data, Primitive::Node(id))
    }

    fn messages(errors: &[ValidationError]) -> Vec<&str> {
        errors.iter().map(|error| error.message.as_str()).collect()
    }

    #[test]
    fn control_and_space_checks_are_ported() {
        let (data, _) = node_with_tags(
            1,
            &[("description", " x "), ("phone", "1\u{200e}2"), ("na me", "x")],
        );
        let errors = run(&data);
        assert!(messages(&errors).contains(&"Property values start or end with white space"));
        assert!(messages(&errors).contains(&"Tag value contains non-printing (usually invisible) character"));
        assert!(messages(&errors).contains(&"Invalid white space in property key"));
    }

    #[test]
    fn unknown_preset_values_get_a_suggestion() {
        let (data, _) = node_with_tags(1, &[("building", "tomb")]);
        let errors = run(&data);
        assert!(errors.iter().any(|error| {
            error.message == "Unknown property value"
                && error
                    .description
                    .as_deref()
                    .is_some_and(|text| text.contains("tomb") && text.contains("home"))
        }));
    }

    #[test]
    fn region_specific_values_are_rejected_outside_their_region() {
        // Liechtenstein is not in the EU/RU region of `memorial=stolperstein`.
        let (data, _) = node_with_tags(1, &[("historic", "memorial"), ("memorial", "stolperstein")]);
        let errors = run(&data);
        assert!(errors.iter().any(|error| {
            error.message == "Value from a preset is invalid in this region"
                && error
                    .description
                    .as_deref()
                    .is_some_and(|text| text.contains("Memorial"))
        }));
    }

    #[test]
    fn deprecated_suggestions_are_filtered() {
        // `natural=marsh` is the closest preset/ignore value to `arch`, but it
        // is deprecated, so JOSM does not suggest it (and reports nothing).
        let (data, _) = node_with_tags(1, &[("natural", "arch")]);
        let errors = run(&data);
        assert!(
            errors
                .iter()
                .all(|error| error.message != "Unknown property value"),
            "{errors:?}"
        );
    }

    #[test]
    fn supplementary_plane_characters_are_not_flagged_like_java() {
        // Java's String.chars() sees UTF-16 code units, so an emoji such as
        // U+1F6B2 is never matched against the suspicious BMP/SMP blocks.
        let (data, _) = node_with_tags(1, &[("direction_east", "\u{1F6B2} Feldkirch")]);
        let errors = run(&data);
        assert!(errors.iter().all(|error| !error
            .message
            .starts_with("Tag value contains unusual Unicode character")));
    }

    #[test]
    fn multipolygon_outer_repeats_are_checked() {
        let mut data = DataSet::default();
        let mut outer_tags = Tags::new();
        outer_tags.put("natural", "water");
        let mut way = Way::new(10);
        way.nodes = vec![1, 2, 3, 1];
        way.tags = outer_tags;
        data.ways.insert(10, way);
        let mut tags = Tags::new();
        tags.put("type", "multipolygon");
        tags.put("natural", "water");
        let mut members = Vec::new();
        members.push(rosm_core::model::Member {
            kind: "way".to_owned(),
            id: 10,
            role: "outer".to_owned(),
        });
        let mut relation = Relation::new(5);
        relation.members = members;
        relation.tags = tags;
        data.relations.insert(5, relation);
        let errors = run(&data);
        assert!(messages(&errors).contains(&"Multipolygon outer way repeats major tag of relation"));
    }
}

