//! The Rust port of `src/org/openstreetmap/josm/tools/HttpClient.java`.
//!
//! One function: `isRedirect`, the HTTP redirection status check. No I/O and no state:
//! the status code decides it.

#![forbid(unsafe_code)]

/// Port of `isRedirect` (`src/org/openstreetmap/josm/tools/HttpClient.java:875`).
pub fn is_redirect(status_code: i64) -> Result<bool, String> {
    // int in Java: truncate like the wrapper's i64 -> i32 conversion would.
    let status = status_code as i32;
    Ok(matches!(status, 301 | 302 | 303 | 307 | 308))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redirect_codes() {
        for code in [301, 302, 303, 307, 308] {
            assert!(is_redirect(code).unwrap(), "{code}");
        }
        for code in [200, 300, 304, 0, -1, 399] {
            assert!(!is_redirect(code).unwrap(), "{code}");
        }
    }
}
