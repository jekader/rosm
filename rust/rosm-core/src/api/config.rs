//! Client configuration: API base URL and the OAuth2 bearer token.
//!
//! The token is read from `ROSM_OSM_TOKEN`, or from the file named by
//! `ROSM_OSM_TOKEN_FILE` when the environment variable is absent. It is kept in memory
//! only; `Debug` redacts it and nothing in the client writes or logs it.

use std::fmt;
use std::path::PathBuf;

use super::ApiError;

/// Default API root: the OSM development server JOSM uses. (`apis.dev.openstreetmap.org`
/// is only the directory of dev instances and returns 404 for API paths.)
pub const DEFAULT_BASE_URL: &str = "https://master.apis.dev.openstreetmap.org/api";
pub const TOKEN_ENV: &str = "ROSM_OSM_TOKEN";
pub const TOKEN_FILE_ENV: &str = "ROSM_OSM_TOKEN_FILE";
/// Optional override of the API root (tests, other OSM instances).
pub const BASE_URL_ENV: &str = "ROSM_OSM_API_URL";

#[derive(Clone)]
pub struct ApiConfig {
    base_url: String,
    token: Option<String>,
}

impl Default for ApiConfig {
    fn default() -> Self {
        Self::new(DEFAULT_BASE_URL)
    }
}

impl ApiConfig {
    pub fn new(base_url: impl Into<String>) -> Self {
        Self {
            base_url: normalize_base_url(&base_url.into()),
            token: None,
        }
    }

    /// Reads the base URL and token from the environment. A missing token is fine:
    /// read-only calls (capabilities, download) work anonymously.
    pub fn from_env() -> Result<Self, ApiError> {
        let base_url = std::env::var(BASE_URL_ENV).ok();
        let token = std::env::var(TOKEN_ENV).ok();
        let token_file = std::env::var(TOKEN_FILE_ENV).ok().map(PathBuf::from);
        Self::from_values(base_url, token, token_file)
    }

    /// Testable core of [`ApiConfig::from_env`].
    pub fn from_values(
        base_url: Option<String>,
        token: Option<String>,
        token_file: Option<PathBuf>,
    ) -> Result<Self, ApiError> {
        let mut config = Self::new(base_url.as_deref().unwrap_or(DEFAULT_BASE_URL));
        let token = token.filter(|value| !value.trim().is_empty());
        if let Some(token) = token {
            config.token = Some(token.trim().to_string());
        } else if let Some(path) = token_file {
            config = config.with_token_file(path)?;
        }
        Ok(config)
    }

    /// Sets the token directly (the caller already has the secret).
    pub fn with_token(mut self, token: impl Into<String>) -> Self {
        let token = token.into();
        let token = token.trim();
        self.token = (!token.is_empty()).then(|| token.to_string());
        self
    }

    /// Reads the token from a file. The path is reported on failure, never the contents.
    pub fn with_token_file(mut self, path: impl Into<PathBuf>) -> Result<Self, ApiError> {
        let path = path.into();
        let contents = std::fs::read_to_string(&path).map_err(|error| {
            ApiError::Config(format!(
                "cannot read token file {}: {error}",
                path.display()
            ))
        })?;
        let token = contents.trim();
        self.token = (!token.is_empty()).then(|| token.to_string());
        Ok(self)
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    pub fn token(&self) -> Option<&str> {
        self.token.as_deref()
    }

    /// Joins an API path such as `/0.6/capabilities` onto the base URL.
    pub(crate) fn url(&self, path: &str) -> String {
        format!("{}{}", self.base_url, path)
    }
}

impl fmt::Debug for ApiConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ApiConfig")
            .field("base_url", &self.base_url)
            .field("token", &self.token.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

fn normalize_base_url(base_url: &str) -> String {
    let trimmed = base_url.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        DEFAULT_BASE_URL.to_string()
    } else {
        trimmed.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_and_normalizes_the_base_url() {
        assert_eq!(ApiConfig::default().base_url(), DEFAULT_BASE_URL);
        assert_eq!(
            ApiConfig::new("http://127.0.0.1:9/api/").url("/0.6/capabilities"),
            "http://127.0.0.1:9/api/0.6/capabilities"
        );
    }

    #[test]
    fn debug_redacts_the_token() {
        let config = ApiConfig::new("http://localhost").with_token("secret-token");
        let text = format!("{config:?}");
        assert!(!text.contains("secret-token"));
        assert!(text.contains("<redacted>"));
    }

    #[test]
    fn token_file_is_trimmed_and_env_token_wins() {
        let dir = std::env::temp_dir().join(format!("rosm-api-config-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("token");
        std::fs::write(&path, "  from-file\n").unwrap();

        let from_file = ApiConfig::from_values(None, None, Some(path.clone())).expect("config");
        assert_eq!(from_file.token(), Some("from-file"));

        let from_env =
            ApiConfig::from_values(None, Some("from-env".into()), Some(path)).expect("config");
        assert_eq!(from_env.token(), Some("from-env"));

        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn unreadable_token_file_is_a_config_error() {
        let error =
            ApiConfig::from_values(None, None, Some(PathBuf::from("/nonexistent/rosm-token")))
                .unwrap_err();
        assert!(matches!(error, ApiError::Config(_)));
    }
}
