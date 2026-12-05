//! The Rust port of `src/org/openstreetmap/josm/data/sources/`.
//!
//! One function: `getLocalizedCountry`, which maps an ISO 3166-1 alpha-2 code to its English
//! display name (as Java's `new Locale("en", code).getDisplayCountry()` does under the default
//! English locale). Java's `Locale` normalizes the country to ASCII uppercase only (`a-z` →
//! `A-Z`), so the input is uppercased first; unknown codes are returned uppercased, and the empty
//! code is the "world" region. The name table is CLDR data, kept in `data/countries.tsv`.

#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::sync::OnceLock;

/// ASCII uppercase, matching Java `Locale`'s country normalization (non-ASCII is unchanged).
fn ascii_upper(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_ascii_lowercase() {
                (c as u8 - b'a' + b'A') as char
            } else {
                c
            }
        })
        .collect()
}

/// The CLDR country-name table (uppercase alpha-2 code -> English name), read from a data file.
fn country_names() -> &'static HashMap<&'static str, &'static str> {
    static MAP: OnceLock<HashMap<&'static str, &'static str>> = OnceLock::new();
    MAP.get_or_init(|| {
        let mut map = HashMap::new();
        for line in include_str!("data/countries.tsv").lines() {
            if let Some((code, name)) = line.split_once('=') {
                map.insert(code, name);
            }
        }
        map
    })
}

/// Port of `getLocalizedCountry` (`src/org/openstreetmap/josm/data/sources/SourceInfo.java:214`).
pub fn get_localized_country(country_code: String) -> Result<String, String> {
    let upper = ascii_upper(&country_code);
    Ok(country_names()
        .get(upper.as_str())
        .copied()
        .unwrap_or(&upper)
        .to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_countries() {
        assert_eq!(get_localized_country("DE".into()).unwrap(), "Germany");
        assert_eq!(get_localized_country("de".into()).unwrap(), "Germany");
        assert_eq!(
            get_localized_country("GB".into()).unwrap(),
            "United Kingdom"
        );
        assert_eq!(get_localized_country("US".into()).unwrap(), "United States");
        assert_eq!(get_localized_country("".into()).unwrap(), "Worldwide");
        assert_eq!(get_localized_country("XX".into()).unwrap(), "XX");
        assert_eq!(get_localized_country("straße".into()).unwrap(), "STRAßE");
    }
}
