//! The Rust port of `src/org/openstreetmap/josm/io/ChangesetClosedException.java`.
//!
//! One function: `errorHeaderMatchesPattern`, which recognizes the OSM API 409 error
//! header `The changeset (\d+) was closed at (.*)` with Java's `Matcher.matches()`
//! semantics: ASCII digits, and `.` does not cross line terminators. The regex is
//! hand-written, so no regex engine is needed.

#![forbid(unsafe_code)]

/// Port of `errorHeaderMatchesPattern` (`src/org/openstreetmap/josm/io/ChangesetClosedException.java:66`).
pub fn error_header_matches_pattern(error_header: String) -> Result<bool, String> {
    // Java: `if (errorHeader == null) return false;` then
    // `Pattern.compile(ERROR_HEADER_PATTERN).matcher(errorHeader).matches()` with
    // ERROR_HEADER_PATTERN = "The changeset (\\d+) was closed at (.*)".
    const PREFIX: &str = "The changeset ";
    const MIDDLE: &str = " was closed at ";
    let Some(rest) = error_header.strip_prefix(PREFIX) else {
        return Ok(false);
    };
    // `\d` is ASCII-only in Java unless UNICODE_CHARACTER_CLASS is set.
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 {
        return Ok(false);
    }
    let Some(tail) = rest[digits..].strip_prefix(MIDDLE) else {
        return Ok(false);
    };
    // `.*` matches anything except a line terminator, and `matches()` anchors the end.
    Ok(!tail.chars().any(is_java_line_terminator))
}

/// The characters Java's `.` does not match (without DOTALL): `\n`, `\r`, `\u0085`,
/// `\u2028`, `\u2029`.
fn is_java_line_terminator(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{85}' | '\u{2028}' | '\u{2029}')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(s: &str) -> bool {
        error_header_matches_pattern(s.to_owned()).unwrap()
    }

    #[test]
    fn matches() {
        assert!(m("The changeset 123 was closed at 2020-01-01T00:00:00Z"));
        assert!(m("The changeset 0 was closed at "));
        assert!(m("The changeset 12 was closed at x suffix"));
    }

    #[test]
    fn rejects() {
        assert!(!m("the changeset 12 was closed at x"));
        assert!(!m("The changeset 12a was closed at x"));
        assert!(!m("The changeset  12 was closed at x"));
        assert!(!m("The changeset 12 was closed"));
        assert!(!m("The changeset 12 was closed at x\ny"));
        assert!(!m("The changeset 12 was closed at x\ry"));
        assert!(!m("prefix The changeset 12 was closed at x"));
        // Java's `\d` is ASCII-only by default.
        assert!(!m("The changeset ١٢ was closed at x"));
        assert!(!m(""));
    }
}
