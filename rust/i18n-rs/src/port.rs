//! The Rust port of `src/org/openstreetmap/josm/tools/I18n.java`.
//!
//! The three pure helpers: the translation markers (identity at runtime) and `escape`,
//! which prepares a string for `MessageFormat`.

#![forbid(unsafe_code)]

/// Port of `marktr` (`src/org/openstreetmap/josm/tools/I18n.java:255`).
pub fn marktr(text: String) -> Result<String, String> {
    Ok(text)
}

/// Port of `marktrc` (`src/org/openstreetmap/josm/tools/I18n.java:259`).
pub fn marktrc(context: String, text: String) -> Result<String, String> {
    let _ = context;
    Ok(text)
}

/// Port of `escape` (`src/org/openstreetmap/josm/tools/I18n.java:368`).
pub fn escape(msg: String) -> Result<String, String> {
    Ok(msg
        .replace('\'', "''")
        .replace('{', "'{'")
        .replace('}', "'}'"))
}
