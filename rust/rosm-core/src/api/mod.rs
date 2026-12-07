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
mod session;

pub use changes::{ChangesetTags, DiffEntry, DiffResult, PrimitiveKind, has_changes, osm_change};
pub use client::{Capabilities, OsmApi};
pub use config::{
    ACCESS_TOKEN_ENV, ApiConfig, BASE_URL_ENV, CLIENT_ID_ENV, CLIENT_SECRET_ENV, DEFAULT_BASE_URL,
    OAuthSession, REFRESH_TOKEN_ENV, TOKEN_ENV, TOKEN_EXPIRES_AT_ENV, TOKEN_FILE_ENV,
    TOKEN_URL_ENV,
};
pub use error::ApiError;
pub use gui::{
    Bounds, Changeset, ChangesetComment, DiffError, GeocodeResult, HttpRequest, HttpResponse, Note,
    NoteComment, OAuthToken, Transport, UploadConflict, UploadResult, UreqTransport,
    build_osm_change, http_get_bytes, oauth_authorize_url, parse_changeset, parse_changesets,
    parse_diff_result, parse_nominatim, parse_notes,
};
pub use session::{
    Bbox, ConflictItem, ConflictKind, ConflictSummary, UploadOutcome, download, upload,
};
