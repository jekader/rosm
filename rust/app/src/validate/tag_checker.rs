//! Port of `org.openstreetmap.josm.data.validation.tests.TagChecker`.
//!
//! The headless CLI runs the checker without tagging presets (JOSM loads them in the
//! GUI), so the preset-based key/value spelling checks are wired but inert there; the
//! checks that always run are ported: control characters, key/value length and
//! whitespace, empty values, unusual Unicode characters, HTML entities, FIXME tags and
//! the multipolygon area-tag checks (including outer ways repeating relation tags).
//! The preset engine lives in [`crate::validate::presets`].

use crate::osm::{DataSet, Relation, Tags};
use crate::validate::presets::PresetIndex;
use crate::validate::{
    Prim, Severity, TestError, is_tagged, is_uninteresting_key, java_string_hash,
};

const TEST_CLASS: &str = "org.openstreetmap.josm.data.validation.tests.TagChecker";
const TEST_NAME: &str = "Tag checker";
const MULTIPOLYGON_TAGS: &str = "Multipolygon tags";
const NO_AREA_KEYS: &[&str] = &["name", "area", "ref", "access", "operator"];
const MAX_TAG_LENGTH: usize = 255;
const MAX_LEVENSHTEIN_DISTANCE: usize = 2;

pub fn run(ds: &DataSet) -> Vec<TestError> {
    run_with(ds, None, false)
}

/// Runs the checker with an optional preset index and the `validator.other` flag.
pub fn run_with(
    ds: &DataSet,
    presets: Option<&PresetIndex>,
    include_other: bool,
) -> Vec<TestError> {
    let mut errors = Vec::new();
    for node in &ds.nodes {
        check_primitive(
            ds,
            Prim::Node(node.id),
            &node.tags,
            presets,
            include_other,
            &mut errors,
        );
    }
    for way in &ds.ways {
        check_primitive(
            ds,
            Prim::Way(way.id),
            &way.tags,
            presets,
            include_other,
            &mut errors,
        );
    }
    for relation in &ds.relations {
        check_primitive(
            ds,
            Prim::Relation(relation.id),
            &relation.tags,
            presets,
            include_other,
            &mut errors,
        );
    }
    errors
}

fn check_primitive(
    ds: &DataSet,
    prim: Prim,
    tags: &Tags,
    presets: Option<&PresetIndex>,
    include_other: bool,
    errors: &mut Vec<TestError>,
) {
    if !is_tagged(tags) {
        return;
    }
    // JOSM's MultiMap<OsmPrimitive, String>: at most one error per category per primitive.
    let mut categories: Vec<&'static str> = Vec::new();
    for (key, value) in tags.iter() {
        check_key_simple(prim, key, &mut categories, errors);
        check_value_simple(prim, key, value, include_other, &mut categories, errors);
        if let Some(presets) = presets {
            check_value_complex(
                prim,
                tags,
                key,
                value,
                presets,
                include_other,
                &mut categories,
                errors,
            );
        }
        if include_other && is_fixme(key, value) && !categories.contains(&"FIXME") {
            errors.push(simple(
                "fixme".to_string(),
                None,
                Severity::Other,
                prim,
                false,
            ));
            categories.push("FIXME");
        }
    }
    if let Prim::Relation(id) = prim {
        if tags.get("type") == Some("multipolygon") {
            check_multipolygon_tags(ds, id, tags, errors);
        }
    }
}

fn simple(
    message: String,
    description: Option<String>,
    severity: Severity,
    prim: Prim,
    fixable: bool,
) -> TestError {
    TestError {
        message,
        description,
        code: java_string_hash(TEST_CLASS),
        fixable,
        fix: None,
        severity,
        test: TEST_NAME,
        primitives: vec![prim],
        highlighted: Vec::new(),
        highlighted_segments: Vec::new(),
    }
}

// ---------------------------------------------------------------------------------------
// Key checks
// ---------------------------------------------------------------------------------------

fn check_key_simple(
    prim: Prim,
    key: &str,
    categories: &mut Vec<&'static str>,
    errors: &mut Vec<TestError>,
) {
    if contains_unwanted_non_printing_control_character(key) && !categories.contains(&"ICK") {
        errors.push(simple(
            "Tag key contains non-printing character".to_string(),
            Some(format!("Tag '{key}' invalid.")),
            Severity::Warning,
            prim,
            true,
        ));
        categories.push("ICK");
    }
    let code_points = key.chars().count();
    if code_points > MAX_TAG_LENGTH && !categories.contains(&"LK") {
        errors.push(simple(
            format!("Tag key longer than {MAX_TAG_LENGTH} characters ({code_points} characters)"),
            Some(format!("Tag '{key}' invalid.")),
            Severity::Error,
            prim,
            false,
        ));
        categories.push("LK");
    }
    if key.contains(' ') && !categories.contains(&"IPK") {
        errors.push(simple(
            "Invalid white space in property key".to_string(),
            Some(format!("Tag '{key}' invalid.")),
            Severity::Warning,
            prim,
            false,
        ));
        categories.push("IPK");
    }
}

// ---------------------------------------------------------------------------------------
// Value checks
// ---------------------------------------------------------------------------------------

fn check_value_simple(
    prim: Prim,
    key: &str,
    value: &str,
    include_other: bool,
    categories: &mut Vec<&'static str>,
    errors: &mut Vec<TestError>,
) {
    if contains_unwanted_non_printing_control_character(value) && !categories.contains(&"ICV") {
        errors.push(simple(
            "Tag value contains non-printing (usually invisible) character".to_string(),
            Some(format!("Tag '{key}' invalid.")),
            Severity::Warning,
            prim,
            true,
        ));
        categories.push("ICV");
    }
    if let Some(character) = unusual_unicode_character(key, value) {
        if !categories.contains(&"UUCV") {
            errors.push(simple(
                format!("Tag value contains unusual Unicode character U+{character:04X}"),
                Some(format!("Tag '{key}' invalid.")),
                Severity::Warning,
                prim,
                false,
            ));
            categories.push("UUCV");
        }
    }
    let code_points = value.chars().count();
    if code_points > MAX_TAG_LENGTH && !categories.contains(&"LV") {
        errors.push(simple(
            format!("Tag value longer than {MAX_TAG_LENGTH} characters ({code_points} characters)"),
            Some(format!("Tag '{key}' invalid.")),
            Severity::Error,
            prim,
            false,
        ));
        categories.push("LV");
    }
    if value.trim().is_empty() && !categories.contains(&"EV") {
        errors.push(simple(
            "Tags with empty values".to_string(),
            Some(format!("Tag '{key}' invalid.")),
            Severity::Warning,
            prim,
            false,
        ));
        categories.push("EV");
    }
    const SPACE: &str = "SPACE";
    if (value.starts_with(' ') || value.ends_with(' ')) && !categories.contains(&SPACE) {
        errors.push(simple(
            "Property values start or end with white space".to_string(),
            Some(format!("Tag '{key}' invalid.")),
            Severity::Warning,
            prim,
            false,
        ));
        categories.push(SPACE);
    }
    if value.contains("  ") && !categories.contains(&SPACE) {
        errors.push(simple(
            "Property values contain multiple white spaces".to_string(),
            Some(format!("Tag '{key}' invalid.")),
            Severity::Warning,
            prim,
            false,
        ));
        categories.push(SPACE);
    }
    if include_other
        && value != crate::validate::util::unescape(value)
        && !categories.contains(&"HTML")
    {
        errors.push(simple(
            "Property values contain HTML entity".to_string(),
            Some(format!("Tag '{key}' invalid.")),
            Severity::Other,
            prim,
            false,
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
        .replace('-', "_")
        .replace(':', "_")
        .replace(' ', "_")
        .trim_matches(['-', '_', ';', ':', ','])
        .to_string()
}

/// `harmonizeValue`: lowercase, `-`/space to `_`, strip `-_;:,`.
fn harmonize_value(value: &str) -> String {
    value
        .to_lowercase()
        .replace('-', "_")
        .replace(' ', "_")
        .trim_matches(['-', '_', ';', ':', ','])
        .to_string()
}

fn check_value_complex(
    prim: Prim,
    tags: &Tags,
    key: &str,
    value: &str,
    presets: &PresetIndex,
    include_other: bool,
    categories: &mut Vec<&'static str>,
    errors: &mut Vec<TestError>,
) {
    if value.is_empty() {
        return;
    }
    if !presets.is_key_in_presets(key) {
        let harmonized = harmonize_key(key);
        let fixed = if presets.is_key_in_presets(&harmonized) {
            Some(harmonized)
        } else {
            None
        };
        if let Some(fixed_key) = fixed {
            if fixed_key != key {
                let fixable = !tags.contains_key(&fixed_key);
                errors.push(simple(
                    "Misspelled property key".to_string(),
                    Some(format!("Key '{key}' looks like '{fixed_key}'.")),
                    Severity::Warning,
                    prim,
                    fixable,
                ));
                categories.push("WPK");
            }
        } else if include_other {
            errors.push(simple(
                "Presets do not contain property key".to_string(),
                Some(format!("Key '{key}' not in presets.")),
                Severity::Other,
                prim,
                false,
            ));
            categories.push("UPK");
        }
    } else if !presets.is_tag_in_presets(key, value) {
        let harmonized = harmonize_value(value);
        if harmonized.is_empty() {
            return;
        }
        let preset_values = presets.preset_values(key);
        let mut sets: Vec<&std::collections::HashSet<String>> = Vec::new();
        if let Some(values) = preset_values {
            sets.push(values);
        }
        let mut fixed: Option<String> = None;
        if sets.iter().any(|set| set.contains(&harmonized)) {
            fixed = Some(harmonized);
        } else {
            let mut max_preset_len = 0;
            let mut fix_values: Vec<String> = Vec::new();
            let mut min_distance = MAX_LEVENSHTEIN_DISTANCE + 1;
            for set in &sets {
                for possible in set.iter() {
                    if possible.is_empty() {
                        continue;
                    }
                    max_preset_len = max_preset_len.max(possible.chars().count());
                    if harmonized.chars().count() < 3
                        && possible.chars().count()
                            >= harmonized.chars().count() + MAX_LEVENSHTEIN_DISTANCE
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
            }
            if min_distance <= MAX_LEVENSHTEIN_DISTANCE
                && max_preset_len > MAX_LEVENSHTEIN_DISTANCE
                && !fix_values.is_empty()
                && (harmonized.chars().count() > 3 || min_distance < MAX_LEVENSHTEIN_DISTANCE)
            {
                if fix_values.len() < 2 {
                    fixed = Some(fix_values[0].clone());
                } else {
                    fix_values.sort();
                    errors.push(simple(
                        "Unknown property value".to_string(),
                        Some(format!(
                            "Value '{value}' for key '{key}' is unknown, maybe one of {fix_values:?} is meant?"
                        )),
                        Severity::Warning,
                        prim,
                        false,
                    ));
                    categories.push("WPV");
                    return;
                }
            }
        }
        match fixed {
            Some(fixed) if fixed != value => {
                errors.push(simple(
                    "Unknown property value".to_string(),
                    Some(format!(
                        "Value '{value}' for key '{key}' is unknown, maybe '{fixed}' is meant?"
                    )),
                    Severity::Warning,
                    prim,
                    false,
                ));
                categories.push("WPV");
            }
            _ if include_other => {
                errors.push(simple(
                    "Presets do not contain property value".to_string(),
                    Some(format!("Value '{value}' for key '{key}' not in presets.")),
                    Severity::Other,
                    prim,
                    false,
                ));
                categories.push("UPV");
            }
            _ => {}
        }
    }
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
            let cost = if ca == cb { 0 } else { 1 };
            current[j + 1] = (previous[j + 1] + 1)
                .min(current[j] + 1)
                .min(previous[j] + cost);
        }
        std::mem::swap(&mut previous, &mut current);
    }
    previous[b.len()]
}

// ---------------------------------------------------------------------------------------
// Non-printing and unusual characters
// ---------------------------------------------------------------------------------------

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

fn remove_unwanted_non_printing_control_characters(text: &str) -> String {
    let mut result: String = text
        .chars()
        .filter(|c| {
            !((is_ascii_control_char(*c) && !is_newline_char(*c)) || is_bidi_control_char(*c))
        })
        .collect();
    while result.starts_with(is_joining_char) {
        result.remove(0);
    }
    while result.ends_with(is_joining_char) {
        result.pop();
    }
    result
}

fn unusual_unicode_character(key: &str, value: &str) -> Option<u32> {
    value
        .chars()
        .map(|c| c as u32)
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

// ---------------------------------------------------------------------------------------
// Multipolygon tags
// ---------------------------------------------------------------------------------------

fn check_multipolygon_tags(
    ds: &DataSet,
    relation_id: i64,
    tags: &Tags,
    errors: &mut Vec<TestError>,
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
    if let Some(relation) = ds.relation(relation_id) {
        check_outer_ways_of_relation(ds, relation, errors);
    }
    let code = java_string_hash(TEST_CLASS);
    let (severity, description) = if has_accepted_primary_tag(tags) {
        return;
    } else if tags.contains_key("surface") {
        (Severity::Other, "only surface tag".to_string())
    } else {
        let mut filtered: Vec<&str> = tags
            .iter()
            .map(|(key, _)| key)
            .filter(|key| !is_uninteresting_key(key))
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
                "tag describing the area is missing".to_string(),
            )
        } else {
            (
                Severity::Warning,
                "tag describing the area might be missing".to_string(),
            )
        }
    };
    errors.push(TestError {
        message: MULTIPOLYGON_TAGS.to_string(),
        description: Some(description),
        code,
        fixable: false,
        fix: None,
        severity,
        test: TEST_NAME,
        primitives: vec![Prim::Relation(relation_id)],
        highlighted: vec![Prim::Relation(relation_id)],
        highlighted_segments: Vec::new(),
    });
}

fn check_outer_ways_of_relation(ds: &DataSet, relation: &Relation, errors: &mut Vec<TestError>) {
    let code = java_string_hash(TEST_CLASS);
    for (key, value) in relation.tags.iter() {
        if is_uninteresting_key(key) {
            continue;
        }
        let same_outers: Vec<i64> = relation
            .members
            .iter()
            .filter(|(kind, _, role)| kind == "way" && role == "outer")
            .filter_map(|(_, id, _)| ds.way(*id))
            .filter(|way| way.is_area() && way.tags.get(key) == Some(value))
            .map(|way| way.id)
            .collect();
        if same_outers.is_empty() {
            continue;
        }
        let mut primitives = vec![Prim::Relation(relation.id)];
        primitives.extend(same_outers.iter().map(|id| Prim::Way(*id)));
        let mut synthetic = Tags::new();
        synthetic.put(key, value);
        let accepted = has_accepted_primary_tag(&synthetic);
        errors.push(TestError {
            message: if accepted {
                "Multipolygon outer way repeats major tag of relation".to_string()
            } else {
                "Multipolygon outer way repeats tag of relation".to_string()
            },
            description: Some(format!("Same tag:'{key}'='{value}'")),
            code,
            fixable: false,
            fix: None,
            severity: if accepted {
                Severity::Warning
            } else {
                Severity::Other
            },
            test: TEST_NAME,
            primitives,
            highlighted: Vec::new(),
            highlighted_segments: Vec::new(),
        });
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
    if let Some(seamark) = tags.get("seamark:type") {
        if [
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
            || seamark.ends_with("_zone")
        {
            return true;
        }
    }
    ["harbour", "flood_prone", "bridge", "ruins", "junction"]
        .iter()
        .any(|key| tags.get(key) == Some("yes"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::osm::Node;

    fn node_with_tags(id: i64, tags: &[(&str, &str)]) -> (DataSet, Prim) {
        let mut ds = DataSet::default();
        let mut node_tags = Tags::new();
        for (key, value) in tags {
            node_tags.put(*key, *value);
        }
        ds.nodes.push(Node {
            id,
            lon: 0.0,
            lat: 0.0,
            tags: node_tags,
        });
        (ds, Prim::Node(id))
    }

    #[test]
    fn control_characters_are_detected_and_removed() {
        assert!(!contains_unwanted_non_printing_control_character(""));
        assert!(contains_unwanted_non_printing_control_character("\u{200e}"));
        assert!(contains_unwanted_non_printing_control_character(
            "a\u{202a}b"
        ));
        assert!(contains_unwanted_non_printing_control_character(
            "\u{200c}a"
        ));
        assert!(contains_unwanted_non_printing_control_character(
            "a\u{200d}"
        ));
        assert!(!contains_unwanted_non_printing_control_character("a\nb"));
        assert_eq!(
            remove_unwanted_non_printing_control_characters("\u{200e}a\u{202a}"),
            "a"
        );
        assert_eq!(
            remove_unwanted_non_printing_control_characters("\u{200c}a\u{200d}"),
            "a"
        );
        assert_eq!(
            remove_unwanted_non_printing_control_characters("a\u{200c}b"),
            "a\u{200c}b"
        );
    }

    #[test]
    fn unusual_unicode_characters_match_the_original_tests() {
        // Regression tests #17667, #18322, #18449, #18740, #20437, #20754.
        for (key, value) in [
            (
                "name",
                "Bus 118: Berlin, Rathaus Zehlendorf => Potsdam, Drewitz Stern-Center",
            ),
            ("name", "Καρδίτσα → Λάρισα"),
            ("traffic_sign", "FI:871[← Lippuautomaatti]"),
            ("traffic_sign", "FI:871[↑ Nostopaikka ↑]"),
            ("name", "Cinderella II - Strandvägen ↔ Hagede"),
            ("name", "Tallinn — Narva"),
            ("name", "Hökumət Evi"),
            ("name:ak", "Frɛnkyeman"),
            ("name:bm", "Esipaɲi"),
            ("name:oym", "Wɨlapaleya Ɨtu"),
            ("name:kbp", "Wasɩŋtɔŋ"),
            ("name:kbp", "Kalɩfɔrnii"),
            ("name", "Yuułuʔiłʔatḥ Lands"),
            ("ref", "D36ᴬ"),
            ("old_ref", "D36ᴬ"),
            ("old_ref", "D36ᵂ"),
        ] {
            assert!(
                unusual_unicode_character(key, value).is_none(),
                "{key}={value}"
            );
        }
        for (key, value) in [
            ("name", "D36ᴬ"),
            ("old_ref", "D36ᴫ"),
            ("old_ref", "D36ᵃ"),
            ("name", "a\u{2460}b"),
            ("name", "a\u{1F600}b"),
        ] {
            assert!(
                unusual_unicode_character(key, value).is_some(),
                "{key}={value}"
            );
        }
    }

    #[test]
    fn long_and_empty_values_are_reported() {
        let long = "x".repeat(256);
        let (ds, _) = node_with_tags(1, &[("name", &long)]);
        let errors = run(&ds);
        assert!(
            errors
                .iter()
                .any(|error| error.message.starts_with("Tag value longer than"))
        );
        assert!(errors.iter().any(|error| error.severity == Severity::Error));

        let (ds, _) = node_with_tags(1, &[("name", "  ")]);
        let errors = run(&ds);
        assert!(
            errors
                .iter()
                .any(|error| error.message == "Tags with empty values")
        );
    }

    #[test]
    fn invalid_key_and_value_spaces_are_reported() {
        let (ds, _) = node_with_tags(1, &[("na me", "x"), ("name", " x")]);
        let errors = run(&ds);
        assert!(
            errors
                .iter()
                .any(|error| error.message == "Invalid white space in property key")
        );
        assert!(
            errors
                .iter()
                .any(|error| error.message == "Property values start or end with white space")
        );
    }

    #[test]
    fn multipolygon_tags_are_checked() {
        let mut ds = DataSet::default();
        let mut tags = Tags::new();
        tags.put("type", "multipolygon");
        tags.put("surface", "asphalt");
        ds.relations.push(Relation {
            id: 1,
            members: Vec::new(),
            tags,
        });
        let errors = run(&ds);
        let error = errors
            .iter()
            .find(|error| error.message == MULTIPOLYGON_TAGS)
            .expect("multipolygon error");
        assert_eq!(error.description.as_deref(), Some("only surface tag"));
        assert_eq!(error.severity, Severity::Other);
    }

    #[test]
    fn preset_checks_are_inert_without_presets() {
        let (ds, _) = node_with_tags(1, &[("Name", "Main")]);
        let errors = run(&ds);
        assert!(errors.is_empty(), "{errors:?}");
    }

    #[test]
    fn preset_checks_use_the_index_when_given() {
        let presets = PresetIndex::from_xml(
            r#"<presets><preset name="x" type="node"><combo key="highway" values="residential,service"/><text key="name"/></preset></presets>"#,
        );
        let (ds, _) = node_with_tags(1, &[("highway", "residental")]);
        let errors = run_with(&ds, Some(&presets), false);
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert_eq!(errors[0].message, "Unknown property value");
        assert_eq!(
            errors[0].description.as_deref(),
            Some("Value 'residental' for key 'highway' is unknown, maybe 'residential' is meant?")
        );

        let (ds, _) = node_with_tags(1, &[("Name", "Main")]);
        let errors = run_with(&ds, Some(&presets), false);
        assert!(
            errors
                .iter()
                .any(|error| error.message == "Misspelled property key")
        );
    }
}
