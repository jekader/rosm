//! The Rust port of `src/org/openstreetmap/josm/tools/TextUtils.java`.
//!
//! The two URL string helpers: zero-width-space wrapping and privacy stripping.

#![forbid(unsafe_code)]

/// What private information is replaced with.
const STRIPPED: &str = "...stripped...";

/// Port of `wrapLongUrl` (`src/org/openstreetmap/josm/tools/TextUtils.java:37`).
pub fn wrap_long_url(url: String) -> Result<String, String> {
    Ok(url.replace('/', "/\u{200b}").replace('&', "&\u{200b}"))
}

/// Whether `c` is a Java regex `\w` character (ASCII by default).
fn is_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// Port of `stripUrl` (`src/org/openstreetmap/josm/tools/TextUtils.java:50`).
///
/// `PRIVATE_PARAMETERS.matcher(url).replaceAll("$1=" + STRIPPED)` with
/// `(token|key|connectId|secret|password|(?<![\w-])code|verifier)=[^&\s]+`.
pub fn strip_url(url: String) -> Result<String, String> {
    const NAMES: [&str; 7] = [
        "token",
        "key",
        "connectId",
        "secret",
        "password",
        "code",
        "verifier",
    ];
    let mut out = String::with_capacity(url.len());
    let mut at = 0;
    let bytes = url.as_bytes();
    let mut copied = 0;
    while at < url.len() {
        let rest = &url[at..];
        let mut matched = None;
        for name in NAMES {
            if !rest.starts_with(name) {
                continue;
            }
            if name == "code" && at > 0 {
                let prev = url[..at].chars().next_back().unwrap_or('\0');
                if is_word(prev) || prev == '-' {
                    continue;
                }
            }
            let after = at + name.len();
            if bytes.get(after) != Some(&b'=') {
                continue;
            }
            let value_start = after + 1;
            let value_len = url[value_start..]
                .chars()
                .take_while(|c| *c != '&' && !c.is_whitespace())
                .map(char::len_utf8)
                .sum::<usize>();
            if value_len > 0 {
                matched = Some((after, value_start + value_len));
                break;
            }
        }
        match matched {
            Some((name_end, value_end)) => {
                out.push_str(&url[copied..at]);
                out.push_str(&url[at..name_end]);
                out.push('=');
                out.push_str(STRIPPED);
                copied = value_end;
                at = value_end;
            }
            None => at += rest.chars().next().map_or(1, char::len_utf8),
        }
    }
    out.push_str(&url[copied..]);
    Ok(out)
}
