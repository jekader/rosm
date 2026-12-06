//! OSM API 0.6 client (M2 download-upload).
//!
//! The client speaks the OSM editing API over blocking HTTP ([`ureq`]): capabilities,
//! map download, changeset create/close and diff upload. Authentication is an OAuth2
//! bearer token taken from `ROSM_OSM_TOKEN` or the file named by `ROSM_OSM_TOKEN_FILE`;
//! the token is never logged, written or embedded in an error message.
//!
//! Tests use a local `TcpListener` mock ([`tests/api_mock.rs`]) so the suite runs
//! without credentials. The one real dev-API test is skipped unless a token is set.

mod changes;
mod client;
mod config;
mod error;
mod session;

pub use changes::{ChangesetTags, DiffEntry, DiffResult, PrimitiveKind, has_changes, osm_change};
pub use client::{Capabilities, OsmApi};
pub use config::{ApiConfig, BASE_URL_ENV, DEFAULT_BASE_URL, TOKEN_ENV, TOKEN_FILE_ENV};
pub use error::ApiError;
pub use session::{
    Bbox, ConflictItem, ConflictKind, ConflictSummary, UploadOutcome, download, upload,
};
