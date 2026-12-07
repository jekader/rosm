//! The Rust port of `src/org/openstreetmap/josm/data/osm/OsmUtils.java`.
//!
//! The five pure string helpers: OSM boolean parsing and the true/false/reversed checks.

#![forbid(unsafe_code)]

/// Java `String.toLowerCase(Locale.ENGLISH)` for the ASCII tag values these helpers see.
fn english_lower(s: &str) -> String {
    s.chars()
        .flat_map(|c| {
            if c == '\u{0130}' {
                vec!['i', '\u{0307}'].into_iter()
            } else {
                c.to_lowercase().collect::<Vec<_>>().into_iter()
            }
        })
        .collect()
}

/// Check if a tag value represents a boolean true value (exact, case-sensitive).
fn is_true_value(value: &str) -> bool {
    matches!(value, "true" | "yes" | "1" | "on")
}

/// Check if a tag value represents a boolean false value (exact, case-sensitive).
fn is_false_value(value: &str) -> bool {
    matches!(value, "false" | "no" | "0" | "off")
}

/// Port of `getOsmBoolean` (`OsmUtils.java:47`).
pub fn get_osm_boolean(value: String) -> Result<Option<bool>, String> {
    let lower = english_lower(&value);
    if is_true_value(&lower) {
        Ok(Some(true))
    } else if is_false_value(&lower) {
        Ok(Some(false))
    } else {
        Ok(None)
    }
}

/// Port of `getNamedOsmBoolean` (`OsmUtils.java:62`).
pub fn get_named_osm_boolean(value: String) -> Result<String, String> {
    match get_osm_boolean(value.clone())? {
        None => Ok(value),
        Some(true) => Ok("yes".to_string()),
        Some(false) => Ok("no".to_string()),
    }
}

/// Port of `isReversed` (`OsmUtils.java:72`).
pub fn is_reversed(value: String) -> Result<bool, String> {
    Ok(matches!(value.as_str(), "reverse" | "-1"))
}

/// Port of `isTrue` (`OsmUtils.java:90`).
pub fn is_true(value: String) -> Result<bool, String> {
    Ok(is_true_value(&value))
}

/// Port of `isFalse` (`OsmUtils.java:110`).
pub fn is_false(value: String) -> Result<bool, String> {
    Ok(is_false_value(&value))
}
