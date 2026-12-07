//! The Rust port of `src/org/openstreetmap/josm/data/oauth/OAuthParameters.java`.
//!
//! `getHost`: the host of an API URL as `java.net.URI.getHost` sees it, or the input itself
//! when it is empty, not a URI, or a URI without a server authority.

#![forbid(unsafe_code)]

/// Java `URI` reserved characters (RFC 2396).
fn is_reserved(c: char) -> bool {
    matches!(
        c,
        ';' | '/' | '?' | ':' | '@' | '&' | '=' | '+' | '$' | ',' | '[' | ']'
    )
}

/// Java `URI` unreserved characters plus the mark set.
fn is_unreserved(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '!' | '~' | '*' | '\'' | '(' | ')')
}

/// Validates a URI component's characters: unreserved, reserved, escaped, or non-ASCII.
fn valid_component(text: &str) -> bool {
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c == '%' {
            let hex: String = chars.by_ref().take(2).collect();
            if hex.len() != 2 || !hex.chars().all(|h| h.is_ascii_hexdigit()) {
                return false;
            }
        } else if !(is_unreserved(c) || is_reserved(c) || !c.is_ascii()) {
            return false;
        }
    }
    true
}

/// `URI.parseHost` for a non-IPv6 host: hostname characters, then an optional digit port.
fn parse_hostname(hostport: &str) -> Option<(String, ())> {
    let end = hostport
        .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '.')))
        .unwrap_or(hostport.len());
    let host = &hostport[..end];
    let rest = &hostport[end..];
    if let Some(port) = rest.strip_prefix(':') {
        if port.is_empty() || !port.chars().all(|c| c.is_ascii_digit()) {
            return None;
        }
    } else if !rest.is_empty() {
        return None;
    }
    Some((host.to_string(), ()))
}

/// The host of `text` if it parses as a URI with a server-based authority.
fn uri_host(text: &str) -> Option<String> {
    // Fragment: everything after the first '#'.
    let (before_fragment, fragment) = match text.split_once('#') {
        Some((before, fragment)) => (before, fragment),
        None => (text, ""),
    };
    if !valid_component(fragment) {
        return None;
    }
    // Scheme: up to ':' when it comes before any '/', '?' or '#'.
    let mut rest = before_fragment;
    let mut has_scheme = false;
    if let Some(colon) = rest.find(':') {
        let candidate = &rest[..colon];
        if !candidate.contains(['/', '?']) {
            let mut chars = candidate.chars();
            let first = chars.next()?;
            if !first.is_ascii_alphabetic() {
                return None;
            }
            if !chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.')) {
                return None;
            }
            has_scheme = true;
            rest = &rest[colon + 1..];
        }
    }
    let _ = has_scheme;
    if let Some(after) = rest.strip_prefix("//") {
        let end = after.find(['/', '?']).unwrap_or(after.len());
        let authority = &after[..end];
        let path_and_query = &after[end..];
        if !valid_component(path_and_query) {
            return None;
        }
        let hostport = match authority.rfind('@') {
            Some(at) => {
                if !valid_component(&authority[..at]) {
                    return None;
                }
                &authority[at + 1..]
            }
            None => authority,
        };
        if hostport.is_empty() {
            return None;
        }
        if let Some(rest) = hostport.strip_prefix('[') {
            let close = rest.find(']')?;
            let inside = &rest[..close];
            if inside.is_empty()
                || !inside
                    .chars()
                    .all(|c| c.is_ascii_hexdigit() || matches!(c, ':' | '.'))
            {
                return None;
            }
            let after = &rest[close + 1..];
            if let Some(port) = after.strip_prefix(':') {
                if port.is_empty() || !port.chars().all(|c| c.is_ascii_digit()) {
                    return None;
                }
            } else if !after.is_empty() {
                return None;
            }
            return Some(format!("[{inside}]"));
        }
        let (host, ()) = parse_hostname(hostport)?;
        if host.is_empty() {
            return None;
        }
        Some(host)
    } else {
        if !valid_component(rest) {
            return None;
        }
        None
    }
}

/// Port of `getHost` (`src/org/openstreetmap/josm/data/oauth/OAuthParameters.java:133`).
pub fn get_host(api_url: String) -> Result<String, String> {
    if api_url.is_empty() {
        return Ok(api_url);
    }
    Ok(uri_host(&api_url).unwrap_or_else(|| api_url.clone()))
}
