//! The Rust port of `src/org/openstreetmap/josm/data/osm/search/`.
//!
//! The bridge took the one `public static` function with a portable signature,
//! `SearchCompiler.buildSearchStringForTag(String, String)`. The rest of the search
//! compiler is an object graph (`Match` subclasses over `OsmPrimitive`), so it is ported
//! by hand in `rust/app/src/search/` (ADR-014).

#![forbid(unsafe_code)]

/// `SearchCompiler.escapeStringForSearch`: backslashes and double quotes are escaped.
fn escape_string_for_search(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

/// Port of `buildSearchStringForTag` (`src/org/openstreetmap/josm/data/osm/search/SearchCompiler.java:2257`).
///
/// Builds a search string for the given tag. If the value is empty, the existence of the
/// key is checked (`"key"=*`); otherwise the exact value is quoted (`"key"="value"`).
pub fn build_search_string_for_tag(key: String, value: String) -> Result<String, String> {
    let for_key = format!("\"{}\"=", escape_string_for_search(&key));
    if value.is_empty() {
        Ok(format!("{for_key}*"))
    } else {
        Ok(format!("{for_key}\"{}\"", escape_string_for_search(&value)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_and_escapes() {
        assert_eq!(
            build_search_string_for_tag("foo=".into(), "bar\"".into()).unwrap(),
            "\"foo=\"=\"bar\\\"\""
        );
        assert_eq!(
            build_search_string_for_tag("a\\b".into(), "c".into()).unwrap(),
            "\"a\\\\b\"=\"c\""
        );
    }

    #[test]
    fn empty_value_checks_key_existence() {
        assert_eq!(
            build_search_string_for_tag("foo=".into(), String::new()).unwrap(),
            "\"foo=\"=*"
        );
    }
}
