//! JOSM-compatible OSM API presets and OAuth 2.0 defaults.
//!
//! The built-in application credentials and endpoint rules mirror JOSM's
//! `data/oauth/OAuthParameters.java`:
//!
//! * the production API is `https://api.openstreetmap.org/api`, and its
//!   OAuth endpoints live on `https://www.openstreetmap.org/oauth2`;
//! * every other API uses the API URL without its trailing `/api` as the
//!   website, so `https://master.apis.dev.openstreetmap.org/api` uses
//!   `https://master.apis.dev.openstreetmap.org/oauth2`;
//! * the production application is a public client (no secret); the
//!   development application has the built-in client id and secret for the
//!   two `dev.openstreetmap.org` / `apis.dev.openstreetmap.org` servers.
//!
//! Built-in credentials are only returned for the exact server they belong
//! to. A custom server gets no client id and no secret, so a built-in secret
//! can never be sent to an unrelated host.

use std::fmt;

/// The OSM API used by default in the GUI and JOSM.
pub const OSM_API_PRODUCTION: &str = "https://api.openstreetmap.org/api";
/// The OSM master development API (JOSM proposes it in its server history).
pub const OSM_API_DEV_MASTER: &str = "https://master.apis.dev.openstreetmap.org/api";
/// The older OSM 0.6 development API, also accepted by JOSM.
pub const OSM_API_DEV_API06: &str = "https://api06.dev.openstreetmap.org/api";
/// The public OSM website, where the production OAuth application lives.
pub const OSM_WEBSITE_PRODUCTION: &str = "https://www.openstreetmap.org";
/// OSM's loopback redirect URI, the same one JOSM registers.
pub const DEFAULT_REDIRECT_URI: &str = "http://127.0.0.1:8111/oauth_authorization";
/// The scopes JOSM requests (`OsmScopes.getJosmScopes()`), in order.
pub const DEFAULT_SCOPES: &str = "read_gpx write_gpx read_prefs write_prefs write_api write_notes";

/// One server offered in the normal API selector.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ServerPreset {
    /// Stable key used by the UI and tests.
    pub id: &'static str,
    /// Canonical API URL (without `/0.6` and without a trailing slash).
    pub api_url: &'static str,
}

/// The servers JOSM proposes in its API URL control.
pub const SERVER_PRESETS: &[ServerPreset] = &[
    ServerPreset {
        id: "osm",
        api_url: OSM_API_PRODUCTION,
    },
    ServerPreset {
        id: "osm-dev",
        api_url: OSM_API_DEV_MASTER,
    },
];

/// Effective OAuth 2.0 settings for one API server.
#[derive(Clone, PartialEq, Eq)]
pub struct OAuthConfig {
    /// Canonical API URL the settings were derived from.
    pub api_url: String,
    /// Website that serves the OAuth endpoints and web pages.
    pub website: String,
    /// OAuth client id; empty on a custom server without an override.
    pub client_id: String,
    /// OAuth client secret; `None` for public clients (including production).
    pub client_secret: Option<String>,
    /// Browser authorization endpoint.
    pub authorize_url: String,
    /// Token endpoint for code exchange and refresh.
    pub token_url: String,
    /// Loopback redirect URI.
    pub redirect_uri: String,
    /// Space-separated scopes.
    pub scope: String,
    /// Whether the client id/secret are the built-in JOSM defaults.
    pub built_in_client: bool,
}

impl fmt::Debug for OAuthConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OAuthConfig")
            .field("api_url", &self.api_url)
            .field("website", &self.website)
            .field("client_id", &self.client_id)
            .field(
                "client_secret",
                &self.client_secret.as_ref().map(|_| "<redacted>"),
            )
            .field("authorize_url", &self.authorize_url)
            .field("token_url", &self.token_url)
            .field("redirect_uri", &self.redirect_uri)
            .field("scope", &self.scope)
            .field("built_in_client", &self.built_in_client)
            .finish()
    }
}

/// Normalizes an API URL the way ROSM and JOSM accept it: surrounding white
/// space and trailing slashes are removed, and a trailing `/0.6` is dropped
/// so `https://host/api`, `https://host/api/`, and
/// `https://host/api/0.6` all mean the same server.
pub fn normalize_api_url(url: &str) -> String {
    let mut url = url.trim().trim_end_matches('/');
    if let Some(stripped) = url.strip_suffix("/0.6") {
        url = stripped.trim_end_matches('/');
    }
    url.to_owned()
}

/// Normalizes an API URL and falls back to the production server when empty.
pub fn canonical_api_url(url: &str) -> String {
    let normalized = normalize_api_url(url);
    if normalized.is_empty() {
        OSM_API_PRODUCTION.to_owned()
    } else {
        normalized
    }
}

/// The base URL the GUI API client uses for requests: the canonical API root
/// with `/0.6` appended (`https://api.openstreetmap.org/api/0.6`).
pub fn api_client_base_url(api_url: &str) -> String {
    let root = canonical_api_url(api_url);
    if root.ends_with("/0.6") {
        root
    } else {
        format!("{root}/0.6")
    }
}

/// Recovers the canonical API root from a client base URL.
pub fn api_root_from_base_url(base_url: &str) -> String {
    canonical_api_url(base_url)
}

/// Whether `url` is an `http://` or `https://` URL with a host component.
pub fn is_http_url(url: &str) -> bool {
    let url = url.trim();
    let Some(rest) = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
    else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    !authority.is_empty() && !authority.contains(char::is_whitespace)
}

/// The website of an OSM API server: the production API has its own web host
/// (`www.openstreetmap.org`); any other API URL loses a trailing `/api`.
pub fn website_for_api_url(api_url: &str) -> String {
    let api_url = canonical_api_url(api_url);
    if api_url == OSM_API_PRODUCTION {
        return OSM_WEBSITE_PRODUCTION.to_owned();
    }
    api_url
        .strip_suffix("/api")
        .unwrap_or(&api_url)
        .trim_end_matches('/')
        .to_owned()
}

/// The `(authorize, token)` endpoints of an openstreetmap-website server,
/// derived from the API URL like JOSM does.
pub fn oauth_endpoints_for_api(api_url: &str) -> (String, String) {
    let base = format!("{}/oauth2", website_for_api_url(api_url));
    (format!("{base}/authorize"), format!("{base}/token"))
}

/// The built-in client id/secret for a server, or `None` for a custom server.
///
/// Values come from JOSM's `OAuthParameters.java`, where they are public
/// defaults registered for the OSM applications. The production client is a
/// public client without a secret; only the two dev servers carry a secret.
pub fn built_in_client(api_url: &str) -> Option<(&'static str, Option<&'static str>)> {
    let api_url = canonical_api_url(api_url);
    match api_url.as_str() {
        // Provided by taylor.smock in JOSM; the production app is public PKCE.
        OSM_API_PRODUCTION => Some(("edPII614Lm0_0zEpc_QzEltA9BUll93-Y-ugRQUoHMI", None)),
        // JOSM's development application (leading '-' is part of the id).
        OSM_API_DEV_API06 | OSM_API_DEV_MASTER => Some((
            "-QZt6n1btDfqrfJNGUIMZjzcyqTgIV6sy79_W4kmQLM",
            Some("SWnmRD4AdLO-2-ttHE5TR3eLF2McNf7dh0_Z2WNzJdI"),
        )),
        // OpenHistoricalMap, client id provided by 1ec5 (Minh Nguyễn).
        "https://www.openhistoricalmap.org/api" | "https://api.openhistoricalmap.org/api" => {
            Some(("Hl5yIhFS-Egj6aY7A35ouLOuZl0EHjj8JJQQ46IO96E", None))
        }
        // OpenGeofiction, client id provided by wangi (Lee Kindness).
        "https://opengeofiction.net/api" | "https://lugus.opengeofiction.net/api" => {
            Some(("dKB9Fb5H4MxrM3I23UFxNCh5VGiAEQ_20gC7WmXnaaY", None))
        }
        _ => None,
    }
}

/// Derives the built-in OAuth 2.0 configuration for an API URL.
pub fn oauth_config_for_api(api_url: &str) -> OAuthConfig {
    let api_url = canonical_api_url(api_url);
    let website = website_for_api_url(&api_url);
    let (authorize_url, token_url) = oauth_endpoints_for_api(&api_url);
    let (client_id, client_secret, built_in_client) = match built_in_client(&api_url) {
        Some((id, secret)) => (id.to_owned(), secret.map(str::to_owned), true),
        None => (String::new(), None, false),
    };
    OAuthConfig {
        api_url,
        website,
        client_id,
        client_secret,
        authorize_url,
        token_url,
        redirect_uri: DEFAULT_REDIRECT_URI.to_owned(),
        scope: DEFAULT_SCOPES.to_owned(),
        built_in_client,
    }
}

/// RFC 7636 PKCE S256 challenge: base64url without padding of the SHA-256
/// digest of the ASCII code verifier.
pub fn pkce_code_challenge(code_verifier: &str) -> String {
    let digest = crate::plugin::trust::sha256_digest(code_verifier.as_bytes());
    base64_url_no_pad(&digest)
}

fn base64_url_no_pad(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] =
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let value = (b0 << 16) | (b1 << 8) | b2;
        out.push(ALPHABET[((value >> 18) & 0x3f) as usize] as char);
        out.push(ALPHABET[((value >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(ALPHABET[((value >> 6) & 0x3f) as usize] as char);
        }
        if chunk.len() > 2 {
            out.push(ALPHABET[(value & 0x3f) as usize] as char);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_match_josm_production_and_dev_urls() {
        assert_eq!(SERVER_PRESETS.len(), 2);
        assert_eq!(SERVER_PRESETS[0].api_url, OSM_API_PRODUCTION);
        assert_eq!(SERVER_PRESETS[1].api_url, OSM_API_DEV_MASTER);
        assert_eq!(
            OSM_API_DEV_MASTER,
            "https://master.apis.dev.openstreetmap.org/api"
        );
    }

    #[test]
    fn production_uses_the_public_josm_client_without_a_secret() {
        let config = oauth_config_for_api(OSM_API_PRODUCTION);
        assert_eq!(config.client_id, "edPII614Lm0_0zEpc_QzEltA9BUll93-Y-ugRQUoHMI");
        assert_eq!(config.client_secret, None);
        assert_eq!(config.website, "https://www.openstreetmap.org");
        assert_eq!(
            config.authorize_url,
            "https://www.openstreetmap.org/oauth2/authorize"
        );
        assert_eq!(
            config.token_url,
            "https://www.openstreetmap.org/oauth2/token"
        );
        assert!(config.built_in_client);
        assert_eq!(config.redirect_uri, DEFAULT_REDIRECT_URI);
        assert_eq!(config.scope, DEFAULT_SCOPES);
    }

    #[test]
    fn dev_servers_use_the_exact_josm_client_id_and_secret() {
        for api_url in [OSM_API_DEV_MASTER, OSM_API_DEV_API06] {
            let config = oauth_config_for_api(api_url);
            // The leading '-' is part of the id and must not be dropped.
            assert_eq!(
                config.client_id,
                "-QZt6n1btDfqrfJNGUIMZjzcyqTgIV6sy79_W4kmQLM"
            );
            assert_eq!(
                config.client_secret.as_deref(),
                Some("SWnmRD4AdLO-2-ttHE5TR3eLF2McNf7dh0_Z2WNzJdI")
            );
            assert_eq!(config.website, api_url.trim_end_matches("/api"));
            assert_eq!(
                config.authorize_url,
                format!("{}/oauth2/authorize", api_url.trim_end_matches("/api"))
            );
            assert_eq!(
                config.token_url,
                format!("{}/oauth2/token", api_url.trim_end_matches("/api"))
            );
            assert!(config.built_in_client);
        }
    }

    #[test]
    fn url_normalization_accepts_api_and_api_0_6_forms() {
        for raw in [
            "https://master.apis.dev.openstreetmap.org/api",
            "  https://master.apis.dev.openstreetmap.org/api/  ",
            "https://master.apis.dev.openstreetmap.org/api/0.6",
            "https://master.apis.dev.openstreetmap.org/api/0.6/",
        ] {
            assert_eq!(
                normalize_api_url(raw),
                "https://master.apis.dev.openstreetmap.org/api",
                "{raw:?}"
            );
            let config = oauth_config_for_api(raw);
            assert_eq!(config.client_id, "-QZt6n1btDfqrfJNGUIMZjzcyqTgIV6sy79_W4kmQLM");
            assert_eq!(
                config.token_url,
                "https://master.apis.dev.openstreetmap.org/oauth2/token"
            );
        }
        assert_eq!(
            normalize_api_url("https://api.openstreetmap.org/api/0.6/"),
            OSM_API_PRODUCTION
        );
        assert_eq!(
            api_client_base_url("https://api.openstreetmap.org/api"),
            "https://api.openstreetmap.org/api/0.6"
        );
        assert_eq!(
            api_client_base_url("https://api.openstreetmap.org/api/0.6"),
            "https://api.openstreetmap.org/api/0.6"
        );
        assert_eq!(
            api_root_from_base_url("https://api.openstreetmap.org/api/0.6"),
            OSM_API_PRODUCTION
        );
    }

    #[test]
    fn custom_servers_derive_endpoints_but_never_get_built_in_credentials() {
        let config = oauth_config_for_api("https://example.test/osm/api/");
        assert_eq!(config.api_url, "https://example.test/osm/api");
        assert_eq!(config.website, "https://example.test/osm");
        assert_eq!(
            config.authorize_url,
            "https://example.test/osm/oauth2/authorize"
        );
        assert_eq!(config.token_url, "https://example.test/osm/oauth2/token");
        assert!(config.client_id.is_empty());
        assert_eq!(config.client_secret, None);
        assert!(!config.built_in_client);
        // A host that merely looks like a dev host is not the built-in server.
        let lookalike = oauth_config_for_api("https://master.apis.dev.openstreetmap.org.evil.test/api");
        assert!(lookalike.client_id.is_empty());
        assert_eq!(lookalike.client_secret, None);
        assert!(!lookalike.built_in_client);
    }

    #[test]
    fn other_josm_built_in_public_clients_are_recognised() {
        let ohm = oauth_config_for_api("https://www.openhistoricalmap.org/api");
        assert_eq!(ohm.client_id, "Hl5yIhFS-Egj6aY7A35ouLOuZl0EHjj8JJQQ46IO96E");
        assert_eq!(ohm.client_secret, None);
        let ogf = oauth_config_for_api("https://opengeofiction.net/api");
        assert_eq!(ogf.client_id, "dKB9Fb5H4MxrM3I23UFxNCh5VGiAEQ_20gC7WmXnaaY");
        assert_eq!(ogf.client_secret, None);
    }

    #[test]
    fn debug_output_redacts_the_dev_client_secret() {
        let config = oauth_config_for_api(OSM_API_DEV_MASTER);
        let text = format!("{config:?}");
        assert!(!text.contains("SWnmRD4AdLO-2-ttHE5TR3eLF2McNf7dh0_Z2WNzJdI"));
        assert!(text.contains("<redacted>"));
        // The id is public, like JOSM's source constant, and stays visible.
        assert!(text.contains("-QZt6n1btDfqrfJNGUIMZjzcyqTgIV6sy79_W4kmQLM"));
    }

    #[test]
    fn pkce_s256_matches_rfc7636_appendix_b() {
        assert_eq!(
            pkce_code_challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    #[test]
    fn http_url_check_rejects_empty_and_non_http_values() {
        assert!(is_http_url("https://api.openstreetmap.org/api"));
        assert!(is_http_url("http://localhost:3000/api"));
        assert!(!is_http_url(""));
        assert!(!is_http_url("api.openstreetmap.org/api"));
        assert!(!is_http_url("https://"));
        assert!(!is_http_url("file:///tmp/api"));
    }
}
