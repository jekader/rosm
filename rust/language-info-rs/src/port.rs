//! The Rust port of `src/org/openstreetmap/josm/tools/LanguageInfo.java`.
//!
//! `getJavaLocaleCode`: JOSM locale names to the codes the Java runtime understands.

#![forbid(unsafe_code)]

/// Port of `getJavaLocaleCode` (`src/org/openstreetmap/josm/tools/LanguageInfo.java:207`).
pub fn get_java_locale_code(locale_name: String) -> Result<String, String> {
    Ok(match locale_name.as_str() {
        "ca@valencia" => "ca__valencia".to_string(),
        "sr@latin" => "sr__latin".to_string(),
        "he" => "iw_IL".to_string(),
        "id" => "in".to_string(),
        _ => locale_name,
    })
}
