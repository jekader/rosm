//! Typed errors for the OSM API client.
//!
//! Each variant is something the editor can act on: re-authenticate, ask the owner for
//! access, resolve a conflict, retry a network failure, or report a server/parse error.
//! Error messages never contain the authentication token.

use std::fmt;

use super::DiffResult;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ApiError {
    /// The operation needs a token but none was configured.
    MissingToken,
    /// HTTP 401: the token is missing, expired or invalid.
    Unauthorized { message: String },
    /// HTTP 403: the token is valid but the account may not do this.
    Forbidden { message: String },
    /// HTTP 409 on upload: the server rejected the diff. `diff` carries the
    /// server's diffResult (new ids/versions for accepted primitives, the server
    /// version for conflicting ones) and `message` any plain-text conflict detail.
    Conflict {
        message: Option<String>,
        diff: DiffResult,
    },
    /// Any other non-success HTTP status.
    Api { status: u16, message: String },
    /// DNS, connect, TLS, timeout or connection reset.
    Network(String),
    /// The response body exceeded the client's in-memory limit.
    ResponseTooLarge { limit: usize },
    /// The response body could not be parsed.
    Parse(String),
    /// Bad client configuration (for example an unreadable token file).
    Config(String),
    /// Bad argument before a request is sent (bbox, changeset id, diff contents).
    InvalidArgument(String),
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ApiError::MissingToken => write!(
                f,
                "OSM API token is missing: only OSM API changes need a token; \
                 local editing and downloads do not. Set ROSM_OSM_TOKEN or \
                 ROSM_OSM_TOKEN_FILE"
            ),
            ApiError::Unauthorized { message } => {
                write!(f, "OSM API authentication failed (401): {message}")
            }
            ApiError::Forbidden { message } => {
                write!(f, "OSM API access forbidden (403): {message}")
            }
            ApiError::Conflict { message, diff } => {
                let detail = message
                    .as_deref()
                    .unwrap_or("the server rejected the upload");
                write!(
                    f,
                    "OSM API upload conflict (409): {detail} ({} diff entries)",
                    diff.entries.len()
                )
            }
            ApiError::Api { status, message } => {
                write!(f, "OSM API error {status}: {message}")
            }
            ApiError::Network(message) => write!(f, "OSM API network error: {message}"),
            ApiError::ResponseTooLarge { limit } => write!(
                f,
                "OSM API response is larger than the {} MiB limit",
                limit / (1024 * 1024)
            ),
            ApiError::Parse(message) => write!(f, "OSM API response parse error: {message}"),
            ApiError::Config(message) => write!(f, "OSM API configuration error: {message}"),
            ApiError::InvalidArgument(message) => {
                write!(f, "OSM API argument error: {message}")
            }
        }
    }
}

impl std::error::Error for ApiError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_token_message_names_the_credentialed_path_and_how_to_set_it() {
        let text = ApiError::MissingToken.to_string();
        assert!(text.contains("OSM API token is missing"), "{text}");
        assert!(text.contains("local editing"), "{text}");
        assert!(text.contains("ROSM_OSM_TOKEN"), "{text}");
        assert!(text.contains("ROSM_OSM_TOKEN_FILE"), "{text}");
    }
}
