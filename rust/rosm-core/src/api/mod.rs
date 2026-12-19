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

/// Why a response body could not be read.
pub(crate) enum ResponseBodyError {
    /// The served or streamed body is larger than the caller's limit.
    TooLarge { limit: usize },
    /// The connection failed while reading the body.
    Io(String),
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
