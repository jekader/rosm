//! OSM API 0.6 client (M2 download-upload).
//!
//! The client speaks the OSM editing API over blocking HTTP ([`ureq`]): capabilities,
//! map download, changeset create/close and diff upload. Authentication is a bearer
//! token taken from `ROSM_OSM_TOKEN` or the file named by `ROSM_OSM_TOKEN_FILE`; an OAuth2
//! session (`ROSM_OSM_REFRESH_TOKEN` and friends) can refresh its access token. Tokens are
//! never logged, written or embedded in an error message.
//!
//! Tests use a local `TcpListener` mock ([`tests/api_mock.rs`]) so the suite runs
//! without credentials. The one real dev-API test is skipped unless a token is set.
//!
//! [`gui`] is the second API client, grown on the GUI branch for the editor's
//! download/upload/notes/OAuth dialogs; it is Transport-based so the GUI tests run
//! offline. The two were written in parallel worktrees and both are kept: the
//! names re-exported here are the headless app's, and the GUI's colliding names
//! live under [`gui`].

mod changes;
mod client;
mod config;
mod error;
pub mod gui;
pub mod oauth;
mod session;

/// The largest response body either API client reads into memory.
///
/// The OSM API's 50,000-node download cap stays far below this; a larger body
/// means a misconfigured or abusive endpoint, and is refused honestly instead
/// of exhausting memory. `Response::into_string` (which the clients used to
/// call) has its own 10 MiB cap, which a legitimate map download can exceed.
pub(crate) const MAX_RESPONSE_BYTES: usize = 128 * 1024 * 1024;

/// The `User-Agent` every OSM/API request identifies itself with.
///
/// OSM services ask for an identifiable agent (the API's and the tile
/// policy's terms) and may reject `ureq`'s default or an empty one, which
/// looks like an empty download from the app's side.
pub const USER_AGENT: &str = concat!("ROSM/", env!("CARGO_PKG_VERSION"), " (Rust OSM editor)");

/// The `User-Agent` for imagery tile and catalogue downloads.
pub const IMAGERY_USER_AGENT: &str =
    concat!("ROSM/", env!("CARGO_PKG_VERSION"), " (Rust OSM editor; imagery tiles)");

/// What one logged HTTP exchange produced.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HttpLogOutcome {
    /// The server answered, whatever the status.
    Response { status: u16, bytes: usize },
    /// The request could not be sent or the body could not be read.
    Error(String),
}

/// The reason phrase for the statuses the app logs.
fn status_reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        201 => "Created",
        204 => "No Content",
        301 => "Moved Permanently",
        302 => "Found",
        304 => "Not Modified",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        409 => "Conflict",
        410 => "Gone",
        413 => "Payload Too Large",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        _ => "",
    }
}

/// Whether a query parameter name carries a credential.
fn is_sensitive_key(key: &str) -> bool {
    let key = key.to_ascii_lowercase();
    ["token", "secret", "password", "passwd", "code", "verifier", "state", "key"]
        .iter()
        .any(|needle| key.contains(needle))
}

/// `url` with userinfo and credential-bearing query values replaced by `***`.
pub fn redact_url(url: &str) -> String {
    let mut out = url.to_owned();
    // scheme://user:password@host -> scheme://***@host
    if let Some(scheme_end) = out.find("://") {
        let after = scheme_end + 3;
        let authority_end = out[after..]
            .find(['/', '?', '#'])
            .map(|index| after + index)
            .unwrap_or(out.len());
        let authority = &out[after..authority_end];
        if let Some(at) = authority.rfind('@') {
            let host = authority[at + 1..].to_owned();
            out.replace_range(after..authority_end, &format!("***@{host}"));
        }
    }
    if let Some(query_start) = out.find('?') {
        let (head, query) = out.split_at(query_start + 1);
        let fragment_start = query.find('#').unwrap_or(query.len());
        let (query, fragment) = query.split_at(fragment_start);
        let redacted = query
            .split('&')
            .map(|pair| match pair.split_once('=') {
                Some((key, _)) if is_sensitive_key(key) => format!("{key}=***"),
                _ => pair.to_owned(),
            })
            .collect::<Vec<_>>()
            .join("&");
        out = format!("{head}{redacted}{fragment}");
    }
    out
}

/// The JOSM-like one-line log of one HTTP exchange.
pub fn http_log_line(method: &str, url: &str, outcome: &HttpLogOutcome) -> String {
    let url = redact_url(url);
    match outcome {
        HttpLogOutcome::Response { status, bytes } => {
            let reason = status_reason(*status);
            if reason.is_empty() {
                format!("HTTP {method} {url} -> {status} ({bytes} bytes)")
            } else {
                format!("HTTP {method} {url} -> {status} {reason} ({bytes} bytes)")
            }
        }
        HttpLogOutcome::Error(error) => format!(
            "HTTP {method} {url} -> error: {}",
            redact_url(error)
        ),
    }
}

thread_local! {
    /// Tests capture the lines instead of printing them; the app leaves this
    /// empty and the lines go to stdout.
    static HTTP_LOG_CAPTURE: std::cell::RefCell<Option<Vec<String>>> =
        const { std::cell::RefCell::new(None) };
}

/// Logs one HTTP request/response line to stdout, JOSM style.
///
/// Only the method, the redacted URL and the status/size are printed: headers
/// (the bearer token) and request/response bodies never reach the log.
pub fn log_http(method: &str, url: &str, outcome: &HttpLogOutcome) {
    let line = http_log_line(method, url, outcome);
    let captured = HTTP_LOG_CAPTURE.with(|capture| {
        let mut capture = capture.borrow_mut();
        match capture.as_mut() {
            Some(lines) => {
                lines.push(line.clone());
                true
            }
            None => false,
        }
    });
    if !captured {
        println!("{line}");
    }
}

/// Runs `run` while collecting the HTTP log lines it emits on this thread.
#[cfg(test)]
pub(crate) fn capture_http_log<T>(run: impl FnOnce() -> T) -> (T, Vec<String>) {
    HTTP_LOG_CAPTURE.with(|capture| *capture.borrow_mut() = Some(Vec::new()));
    let value = run();
    let lines = HTTP_LOG_CAPTURE.with(|capture| {
        capture
            .borrow_mut()
            .take()
            .expect("the capture was installed above")
    });
    (value, lines)
}

/// Why a response body could not be read.
pub(crate) enum ResponseBodyError {
    /// The served or streamed body is larger than the caller's limit.
    TooLarge { limit: usize },
    /// The connection failed while reading the body.
    Io(String),
}

impl std::fmt::Display for ResponseBodyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TooLarge { limit } => {
                write!(f, "the response is larger than the {limit}-byte limit")
            }
            Self::Io(message) => write!(f, "{message}"),
        }
    }
}

/// Reads a `ureq` response body into bytes, never as a `String`.
///
/// A declared `Content-Length` over `limit` is refused before reading, and the
/// stream is read with `take(limit + 1)` so a server that lies about the length
/// cannot grow the buffer without bound.
pub(crate) fn read_response_body(
    response: ureq::Response,
    limit: usize,
) -> Result<(u16, Vec<u8>), ResponseBodyError> {
    use std::io::Read;

    let status = response.status();
    if let Some(length) = response
        .header("Content-Length")
        .and_then(|value| value.trim().parse::<usize>().ok())
        && length > limit
    {
        return Err(ResponseBodyError::TooLarge { limit });
    }
    let mut body = Vec::new();
    response
        .into_reader()
        .take(limit as u64 + 1)
        .read_to_end(&mut body)
        .map_err(|error| ResponseBodyError::Io(error.to_string()))?;
    if body.len() > limit {
        return Err(ResponseBodyError::TooLarge { limit });
    }
    Ok((status, body))
}

pub use changes::{ChangesetTags, DiffEntry, DiffResult, PrimitiveKind, has_changes, osm_change};
pub use client::{Capabilities, OsmApi};
pub use config::{
    ACCESS_TOKEN_ENV, ApiConfig, BASE_URL_ENV, CLIENT_ID_ENV, CLIENT_SECRET_ENV, DEFAULT_BASE_URL,
    OAuthSession, REFRESH_TOKEN_ENV, TOKEN_ENV, TOKEN_EXPIRES_AT_ENV, TOKEN_FILE_ENV,
    TOKEN_URL_ENV,
};
pub use error::ApiError;
pub use oauth::{
    DEFAULT_REDIRECT_URI, DEFAULT_SCOPES, OAuthConfig, OSM_API_DEV_API06, OSM_API_DEV_MASTER,
    OSM_API_PRODUCTION, OSM_WEBSITE_PRODUCTION, SERVER_PRESETS, ServerPreset, api_client_base_url,
    api_root_from_base_url, built_in_client, canonical_api_url, is_http_url, normalize_api_url,
    oauth_config_for_api, oauth_endpoints_for_api, pkce_code_challenge, website_for_api_url,
};
pub use gui::{
    Bounds, Changeset, ChangesetComment, ChangesetQuery, DiffError, GeocodeResult, HttpRequest,
    HttpResponse, HttpResponseBytes, Note, NoteComment, NotesDownload, NotesQuery, OAuthToken,
    Transport, UploadConflict, UploadResult, UreqTransport, build_osm_change,
    build_osm_change_in, http_get_bytes,
    http_get_bytes_limited, http_get_with_validators, HttpGet, oauth_authorize_url,
    oauth_authorize_url_with_pkce, parse_changeset,
    parse_changesets, parse_diff_result, parse_nominatim, parse_notes, parse_notes_json,
    sort_changesets_newest_first,
};
pub use session::{
    Bbox, ConflictItem, ConflictKind, ConflictSummary, UploadOutcome, download, upload,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_http_log_line_names_the_status_and_size() {
        let line = http_log_line(
            "GET",
            "https://api.example.test/api/0.6/map?bbox=1,2,3,4",
            &HttpLogOutcome::Response {
                status: 200,
                bytes: 42,
            },
        );
        assert_eq!(
            line,
            "HTTP GET https://api.example.test/api/0.6/map?bbox=1,2,3,4 -> 200 OK (42 bytes)"
        );
        // An unknown status keeps the number without inventing a reason.
        let line = http_log_line(
            "PUT",
            "https://example.test/x",
            &HttpLogOutcome::Response {
                status: 418,
                bytes: 0,
            },
        );
        assert!(line.ends_with("-> 418 (0 bytes)"), "{line}");
    }

    #[test]
    fn credentials_are_redacted_from_logged_urls() {
        let line = http_log_line(
            "GET",
            "https://user:pass@example.test/x?access_token=abc&zoom=3&client_secret=s&state=st",
            &HttpLogOutcome::Response {
                status: 403,
                bytes: 0,
            },
        );
        assert!(line.contains("https://***@example.test/x?"), "{line}");
        for secret in ["abc", "pass", "client_secret=s", "state=st"] {
            assert!(!line.contains(secret), "{line}");
        }
        assert!(line.contains("access_token=***"), "{line}");
        assert!(line.contains("zoom=3"), "{line}");
        assert!(line.contains("client_secret=***"), "{line}");
        assert!(line.contains("state=***"), "{line}");
        assert!(line.contains("-> 403 Forbidden (0 bytes)"), "{line}");

        let error = http_log_line(
            "GET",
            "https://example.test/?token=abc",
            &HttpLogOutcome::Error("connection refused".to_owned()),
        );
        assert!(!error.contains("abc"), "{error}");
        assert!(error.contains("token=***"), "{error}");
        assert!(error.contains("connection refused"), "{error}");
    }

    #[test]
    fn a_plain_query_is_left_alone() {
        assert_eq!(
            redact_url("https://example.test/search?q=Main%20St&limit=10"),
            "https://example.test/search?q=Main%20St&limit=10"
        );
        assert_eq!(
            redact_url("https://example.test/x#frag"),
            "https://example.test/x#frag"
        );
    }
}
