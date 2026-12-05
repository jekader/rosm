//! The validation core: test errors and the first two validator tests.
//!
//! This is a slice of Wave 4 (`data/validation`). The two tests implemented here are the ones
//! the recorded `validate` cases exercise; the rest of JOSM's validator (and the full MapCSS
//! engine behind `MapCSSTagChecker`) belongs to later units. The shape follows the original:
//! a `TestError` carries a message, an optional description, the tester's unique code, a
//! severity, and the primitives to show and highlight.

use crate::osm::DataSet;
pub mod mapcss_tag_checker;
pub mod unclosed_ways;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
}

impl Severity {
    /// JOSM's `Severity.toString()` (used for GeoJSON's `severity` property).
    pub fn as_str(self) -> &'static str {
        match self {
            Severity::Error => "Errors",
            Severity::Warning => "Warnings",
        }
    }

    /// JOSM's `Severity.getLevel()`.
    pub fn level(self) -> i32 {
        match self {
            Severity::Error => 1,
            Severity::Warning => 2,
        }
    }
}

/// A reference to a primitive by type and local id.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Prim {
    Node(i64),
    Way(i64),
}

#[derive(Clone, Debug)]
pub struct TestError {
    pub message: String,
    pub description: Option<String>,
    /// `TestError.getUniqueCode()`: the tester class name's `String.hashCode()`.
    pub code: i32,
    pub fixable: bool,
    pub severity: Severity,
    /// `Test.getName()`.
    pub test: &'static str,
    pub primitives: Vec<Prim>,
    pub highlighted: Vec<Prim>,
}

/// Java's `String.hashCode()`.
pub fn java_string_hash(text: &str) -> i32 {
    text.encode_utf16().fold(0i32, |hash, unit| {
        hash.wrapping_mul(31).wrapping_add(i32::from(unit))
    })
}

/// The enabled tests, in the order `OsmValidator.getEnabledTests(false)` returns them
/// (a `TreeMap` keyed by class name: `MapCSSTagChecker` before `UnclosedWays`).
pub fn run_all(ds: &DataSet) -> Vec<TestError> {
    let mut errors = Vec::new();
    errors.extend(mapcss_tag_checker::run(ds));
    errors.extend(unclosed_ways::run(ds));
    errors
}

/// `OsmUtils.getOsmBoolean`: `Some(true)`/`Some(false)` for the usual OSM boolean spellings,
/// `None` for anything else.
pub fn osm_boolean(value: &str) -> Option<bool> {
    match value {
        "yes" | "true" | "1" => Some(true),
        "no" | "false" | "0" => Some(false),
        _ => None,
    }
}
