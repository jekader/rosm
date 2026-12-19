//! Client configuration: API base URL and the OAuth2 bearer token.
//!
//! The token is read from `ROSM_OSM_TOKEN`, or from the file named by
//! `ROSM_OSM_TOKEN_FILE` when the environment variable is absent. It is kept in memory
//! only; `Debug` redacts it and nothing in the client writes or logs it.

use std::fmt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use super::ApiError;

/// Default API root: the OSM development server JOSM uses. (`apis.dev.openstreetmap.org`
/// is only the directory of dev instances and returns 404 for API paths.)
pub const DEFAULT_BASE_URL: &str = "https://master.apis.dev.openstreetmap.org/api";
pub const TOKEN_ENV: &str = "ROSM_OSM_TOKEN";
pub const TOKEN_FILE_ENV: &str = "ROSM_OSM_TOKEN_FILE";
/// OAuth2 refresh-flow inputs (all optional; a bearer token still works on its own).
pub const CLIENT_ID_ENV: &str = "ROSM_OSM_CLIENT_ID";
pub const CLIENT_SECRET_ENV: &str = "ROSM_OSM_CLIENT_SECRET";
pub const REFRESH_TOKEN_ENV: &str = "ROSM_OSM_REFRESH_TOKEN";
pub const ACCESS_TOKEN_ENV: &str = "ROSM_OSM_ACCESS_TOKEN";
pub const TOKEN_URL_ENV: &str = "ROSM_OSM_TOKEN_URL";
pub const TOKEN_EXPIRES_AT_ENV: &str = "ROSM_OSM_TOKEN_EXPIRES_AT";
/// Optional override of the API root (tests, other OSM instances).
pub const BASE_URL_ENV: &str = "ROSM_OSM_API_URL";

#[derive(Clone)]
pub struct ApiConfig {
    base_url: String,
    /// A static bearer token (`ROSM_OSM_TOKEN` / the token file).
    token: Option<String>,
    /// The OAuth2 session, when one is configured. Shared so a refresh updates every
    /// clone of the config.
    oauth: Option<OAuthSession>,
}

/// The mutable part of an OAuth2 session: current access token, rotation-capable refresh
/// token and expiry. Never prints the secrets.
#[derive(Clone, Default)]
pub struct OAuthSession {
    inner: Arc<Mutex<OAuthState>>,
}

#[derive(Clone, Default)]
struct OAuthState {
    access_token: Option<String>,
    refresh_token: Option<String>,
    client_id: Option<String>,
    client_secret: Option<String>,
    token_url: Option<String>,
    issued_at: Option<u64>,
    expires_at: Option<u64>,
    scopes: Vec<String>,
}

impl fmt::Debug for OAuthSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OAuthSession").finish_non_exhaustive()
    }
}

impl OAuthSession {
    /// Locks the session state, recovering the data if another thread panicked while
    /// holding it. The state is a plain token bag, so a poisoned lock is still usable;
    /// propagating the panic here would take the whole editor down for no gain.
    fn lock(&self) -> std::sync::MutexGuard<'_, OAuthState> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn new(refresh_token: impl Into<String>) -> Self {
        let session = OAuthSession::default();
        {
            let mut state = session.lock();
            state.refresh_token = Some(refresh_token.into());
        }
        session
    }

    pub fn with_access_token(self, access_token: impl Into<String>) -> Self {
        self.lock().access_token = Some(access_token.into());
        self
    }

    pub fn with_client(self, client_id: impl Into<String>, client_secret: Option<String>) -> Self {
        {
            let mut state = self.lock();
            state.client_id = Some(client_id.into());
            state.client_secret = client_secret;
        }
        self
    }

    pub fn with_token_url(self, url: impl Into<String>) -> Self {
        self.lock().token_url = Some(url.into());
        self
    }

    pub fn with_expires_at(self, unix_seconds: u64) -> Self {
        {
            let mut state = self.lock();
            state.issued_at = Some(now());
            state.expires_at = Some(unix_seconds);
        }
        self
    }

    pub fn with_scopes(self, scopes: Vec<String>) -> Self {
        self.lock().scopes = scopes;
        self
    }

    pub fn access_token(&self) -> Option<String> {
        self.lock().access_token.clone()
    }

    pub fn refresh_token(&self) -> Option<String> {
        self.lock().refresh_token.clone()
    }

    pub fn token_url(&self) -> Option<String> {
        self.lock().token_url.clone()
    }

    /// `OAuth20Token.shouldRefresh`: refresh once 10% of the token's lifespan is left.
    pub fn should_refresh(&self, now: u64) -> bool {
        let state = self.lock();
        if state.refresh_token.is_none() {
            return false;
        }
        match state.expires_at {
            None => state.access_token.is_none(),
            Some(expires_at) => match state.issued_at {
                Some(issued_at) if expires_at > issued_at => {
                    now >= expires_at - (expires_at - issued_at) / 10
                }
                _ => now >= expires_at,
            },
        }
    }

    /// The form body for a refresh request (`OAuth20Token.refresh`).
    pub fn refresh_form(&self) -> Option<String> {
        let state = self.lock();
        let refresh = state.refresh_token.as_ref()?;
        let mut form = format!(
            "grant_type=refresh_token&refresh_token={}",
            url_encode(refresh)
        );
        if !state.scopes.is_empty() {
            form.push_str("&scope=");
            form.push_str(&url_encode(&state.scopes.join(" ")));
        }
        if let Some(client_id) = &state.client_id {
            form.push_str("&client_id=");
            form.push_str(&url_encode(client_id));
        }
        if let Some(client_secret) = &state.client_secret {
            form.push_str("&client_secret=");
            form.push_str(&url_encode(client_secret));
        }
        Some(form)
    }

    /// Stores a token response, rotating the refresh token when the server sends one.
    pub fn store_response(
        &self,
        access_token: String,
        refresh_token: Option<String>,
        expires_in: Option<u64>,
    ) {
        let mut state = self.lock();
        state.access_token = Some(access_token);
        if let Some(refresh_token) = refresh_token {
            state.refresh_token = Some(refresh_token);
        }
        let issued = now();
        state.issued_at = Some(issued);
        state.expires_at = expires_in.map(|seconds| issued + seconds);
    }
}

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

fn url_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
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
            oauth: None,
        }
    }

    /// Reads the base URL and token from the environment. A missing token is fine:
    /// read-only calls (capabilities, download) work anonymously.
    pub fn from_env() -> Result<Self, ApiError> {
        let base_url = std::env::var(BASE_URL_ENV).ok();
        let token = std::env::var(TOKEN_ENV).ok();
        let token_file = std::env::var(TOKEN_FILE_ENV).ok().map(PathBuf::from);
        let mut config = Self::from_values(base_url, token, token_file)?;
        if let Ok(refresh_token) = std::env::var(REFRESH_TOKEN_ENV)
            && !refresh_token.trim().is_empty()
        {
            let mut session = OAuthSession::new(refresh_token.trim());
            if let Ok(access) = std::env::var(ACCESS_TOKEN_ENV)
                && !access.trim().is_empty()
            {
                session = session.with_access_token(access.trim());
            }
            // An explicit client id from the environment always wins. When it
            // is absent, use JOSM's built-in application for the configured
            // server, but only for the exact server it belongs to; a custom
            // server gets no client id or secret.
            let explicit_id = std::env::var(CLIENT_ID_ENV)
                .ok()
                .filter(|id| !id.trim().is_empty());
            let explicit_secret = std::env::var(CLIENT_SECRET_ENV)
                .ok()
                .filter(|secret| !secret.trim().is_empty());
            if let Some(client_id) = explicit_id {
                session = session.with_client(client_id, explicit_secret);
            } else if let Some((client_id, secret)) = super::oauth::built_in_client(&config.base_url)
            {
                session = session.with_client(
                    client_id,
                    explicit_secret.or_else(|| secret.map(str::to_owned)),
                );
            }
            if let Ok(url) = std::env::var(TOKEN_URL_ENV) {
                session = session.with_token_url(url);
            }
            if let Some(expires_at) = std::env::var(TOKEN_EXPIRES_AT_ENV)
                .ok()
                .and_then(|value| value.parse::<u64>().ok())
            {
                session = session.with_expires_at(expires_at);
            }
            config.oauth = Some(session);
        }
        Ok(config)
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

    /// The static bearer token (not an OAuth access token).
    pub fn token(&self) -> Option<&str> {
        self.token.as_deref()
    }

    pub fn with_oauth(mut self, session: OAuthSession) -> Self {
        self.oauth = Some(session);
        self
    }

    pub fn oauth(&self) -> Option<&OAuthSession> {
        self.oauth.as_ref()
    }

    /// The token a request would send: the bearer token first, then the OAuth access
    /// token.
    pub fn effective_token(&self) -> Option<String> {
        self.token.clone().or_else(|| {
            self.oauth
                .as_ref()
                .and_then(|session| session.access_token())
        })
    }

    /// Whether a token is configured or can be obtained by refreshing.
    pub fn has_auth(&self) -> bool {
        self.token.is_some()
            || self.oauth.as_ref().is_some_and(|session| {
                session.access_token().is_some() || session.refresh_token().is_some()
            })
    }

    /// The OAuth2 token endpoint: an explicit URL, else derived from the API
    /// URL like JOSM (`/api` removed, then `/oauth2/token`; the production API
    /// uses `https://www.openstreetmap.org/oauth2/token`).
    pub fn token_url(&self) -> String {
        if let Some(url) = self.oauth.as_ref().and_then(|session| session.token_url()) {
            return url;
        }
        super::oauth::oauth_endpoints_for_api(&self.base_url).1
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
            .field("oauth", &self.oauth)
            .finish()
    }
}

fn normalize_base_url(base_url: &str) -> String {
    let trimmed = super::oauth::normalize_api_url(base_url);
    if trimmed.is_empty() {
        DEFAULT_BASE_URL.to_string()
    } else {
        trimmed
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
    fn token_url_uses_josms_derived_endpoints() {
        assert_eq!(
            ApiConfig::new("https://api.openstreetmap.org/api")
                .with_oauth(OAuthSession::new("refresh"))
                .token_url(),
            "https://www.openstreetmap.org/oauth2/token"
        );
        assert_eq!(
            ApiConfig::new("https://master.apis.dev.openstreetmap.org/api/0.6")
                .token_url(),
            "https://master.apis.dev.openstreetmap.org/oauth2/token"
        );
        assert_eq!(
            ApiConfig::new("https://example.test/osm/api").token_url(),
            "https://example.test/osm/oauth2/token"
        );
    }

    #[test]
    fn base_url_normalization_accepts_api_0_6_forms() {
        assert_eq!(
            ApiConfig::new("https://master.apis.dev.openstreetmap.org/api/0.6/").base_url(),
            "https://master.apis.dev.openstreetmap.org/api"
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

    #[test]
    fn a_poisoned_oauth_lock_is_recovered_instead_of_panicking() {
        let session = OAuthSession::new("refresh-token").with_access_token("access-token");
        let shared = session.clone();
        // A panicking thread poisons the mutex; the session must keep working.
        let _ = std::thread::spawn(move || {
            let _guard = shared.inner.lock().expect("lock");
            panic!("poison the OAuth lock");
        })
        .join();
        assert_eq!(session.access_token().as_deref(), Some("access-token"));
        assert_eq!(session.refresh_token().as_deref(), Some("refresh-token"));
        assert!(!session.should_refresh(0));
    }
}
