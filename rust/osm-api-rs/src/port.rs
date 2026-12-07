//! The Rust port of `src/org/openstreetmap/josm/io/OsmApi.java`.
//!
//! `normalizeApiUrl`: trim like Java `String.strip` and drop trailing slashes, but keep the
//! `://` of a bare scheme.

#![forbid(unsafe_code)]

/// Java `Character.isWhitespace`: Unicode space separators except the non-breaking ones,
/// line and paragraph separators, and the ASCII control whitespace.
fn is_java_whitespace(c: char) -> bool {
    match c {
        '\t' | '\n' | '\u{000B}' | '\u{000C}' | '\r' | '\u{001C}'..='\u{001F}' => true,
        _ => {
            matches!(
                c,
                '\u{0020}' | '\u{1680}' | '\u{2000}'
                    ..='\u{200A}' | '\u{2028}' | '\u{2029}' | '\u{205F}' | '\u{3000}'
            )
        }
    }
}

/// Java `Character.isSpaceChar`: Unicode categories Zs, Zl and Zp.
fn is_space_char(c: char) -> bool {
    matches!(
        c,
        '\u{0020}' | '\u{00A0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200A}' | '\u{2028}' | '\u{2029}' | '\u{202F}' | '\u{205F}' | '\u{3000}'
    )
}

/// `Utils.isStrippedChar(c, "\uFEFF\u200B")`: whitespace, space chars, BOM and zero-width space.
fn is_stripped(c: char) -> bool {
    is_java_whitespace(c) || is_space_char(c) || matches!(c, '\u{FEFF}' | '\u{200B}')
}

/// Port of `normalizeApiUrl` (`src/org/openstreetmap/josm/io/OsmApi.java:155`).
pub fn normalize_api_url(server_url: String) -> Result<String, String> {
    let mut url = server_url.trim_matches(is_stripped).to_string();
    while url.ends_with('/') && !url.ends_with("://") {
        url.pop();
    }
    Ok(url)
}
