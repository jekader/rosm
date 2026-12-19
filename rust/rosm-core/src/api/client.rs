//! Blocking OSM API 0.6 client.
//!
//! Endpoints (relative to the configured API root, normally
//! `https://master.apis.dev.openstreetmap.org/api`):
//! `GET /0.6/capabilities`, `GET /0.6/map?bbox=...`, `PUT /0.6/changeset/create`,
//! `PUT /0.6/changeset/{id}/close`, `POST /0.6/changeset/{id}/upload`.
//!
//! HTTP is [`ureq`] (blocking, rustls TLS), so the core needs no async runtime.

use std::time::Duration;

use crate::model::{DataSet, Tags};
use crate::xml::{self, Scanner, escape};

use super::changes::osm_change;
use super::{ApiConfig, ApiError, DiffResult, HttpLogOutcome, log_http};

/// The parts of the capabilities document the editor uses to size requests.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Capabilities {
    pub minimum_api_version: Option<String>,
    pub maximum_api_version: Option<String>,
    /// Maximum bbox area in square degrees.
    pub maximum_area: Option<f64>,
    pub maximum_way_nodes: Option<usize>,
    pub maximum_relation_members: Option<usize>,
    pub maximum_changeset_elements: Option<usize>,
    pub timeout_seconds: Option<u64>,
    pub database_status: Option<String>,
    pub api_status: Option<String>,
    pub gpx_status: Option<String>,
}

pub struct OsmApi {
    config: ApiConfig,
    agent: ureq::Agent,
}

impl OsmApi {
    pub fn new(config: ApiConfig) -> Self {
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(15))
            .timeout_read(Duration::from_secs(120))
            .timeout_write(Duration::from_secs(120))
            .user_agent(super::USER_AGENT)
            .build();
        Self { config, agent }
    }

    pub fn from_env() -> Result<Self, ApiError> {
        Ok(Self::new(ApiConfig::from_env()?))
    }

    pub fn config(&self) -> &ApiConfig {
        &self.config
    }

    /// `GET /0.6/capabilities`.
    pub fn capabilities(&self) -> Result<Capabilities, ApiError> {
        let body = self.request("GET", "/0.6/capabilities", None, false)?;
        parse_capabilities(&body)
    }

    /// `GET /0.6/map?bbox=minlon,minlat,maxlon,maxlat`, parsed into a [`DataSet`].
    pub fn download_map(
        &self,
        minlat: f64,
        minlon: f64,
        maxlat: f64,
        maxlon: f64,
    ) -> Result<DataSet, ApiError> {
        validate_bbox(minlat, minlon, maxlat, maxlon)?;
        let path = format!("/0.6/map?bbox={minlon},{minlat},{maxlon},{maxlat}");
        let body = self.request_bytes("GET", &path)?;
        parse_map_bytes(&body)
    }

    /// `GET <url>` for a map URL. Accepts a full URL on the configured API server or an API
    /// path such as `/0.6/map?bbox=...`; the token is attached like any other request.
    pub fn download_url(&self, url: &str) -> Result<DataSet, ApiError> {
        let url = url.trim();
        let path = if let Some(path) = url.strip_prefix(self.config.base_url()) {
            path
        } else if url.starts_with("/0.6/") {
            url
        } else {
            return Err(ApiError::InvalidArgument(format!(
                "download URL must start with {} (or be an /0.6/ path): {}",
                self.config.base_url(),
                truncate(url, 200)
            )));
        };
        if !path.starts_with("/0.6/") {
            return Err(ApiError::InvalidArgument(format!(
                "download URL has no /0.6/ API path: {}",
                truncate(url, 200)
            )));
        }
        let body = self.request_bytes("GET", path)?;
        parse_map_bytes(&body)
    }

    /// `PUT /0.6/changeset/create`; returns the new changeset id.
    pub fn create_changeset(&self, tags: &Tags) -> Result<i64, ApiError> {
        let body = changeset_xml(tags);
        let text = self.request("PUT", "/0.6/changeset/create", Some(&body), true)?;
        text.trim().parse().map_err(|_| {
            ApiError::Parse(format!(
                "changeset create returned {:?}, expected an id",
                truncate(text.trim(), 200)
            ))
        })
    }

    /// `PUT /0.6/changeset/{id}/close`.
    pub fn close_changeset(&self, id: i64) -> Result<(), ApiError> {
        if id <= 0 {
            return Err(ApiError::InvalidArgument(format!(
                "changeset id must be positive, got {id}"
            )));
        }
        // JOSM sends a CRLF body on close; the API accepts it and it keeps some
        // proxies from turning the PUT into a bodyless request.
        self.request(
            "PUT",
            &format!("/0.6/changeset/{id}/close"),
            Some("\r\n"),
            true,
        )?;
        Ok(())
    }

    /// `POST /0.6/changeset/{id}/upload` with the osmChange document for `changes`.
    ///
    /// On success the diffResult maps temporary ids to server ids and versions; on a
    /// 409 the error is [`ApiError::Conflict`] carrying the server's diffResult so the
    /// editor can show/merge the conflicts.
    pub fn upload_diff(
        &self,
        changeset_id: i64,
        changes: &DataSet,
    ) -> Result<DiffResult, ApiError> {
        if changeset_id <= 0 {
            return Err(ApiError::InvalidArgument(format!(
                "changeset id must be positive, got {changeset_id}"
            )));
        }
        let body = osm_change(changes, changeset_id)?;
        let text = self.request(
            "POST",
            &format!("/0.6/changeset/{changeset_id}/upload"),
            Some(&body),
            true,
        )?;
        DiffResult::parse(&text)
    }

    /// Whether a refresh token is available to renew the access token.
    fn can_refresh(&self) -> bool {
        self.config
            .oauth()
            .is_some_and(|session| session.refresh_token().is_some())
    }

    /// Refreshes the OAuth2 access token (rotating the refresh token when the server
    /// sends a new one). A bearer token alone never reaches this.
    fn refresh_oauth(&self) -> Result<(), ApiError> {
        let Some(session) = self.config.oauth() else {
            return Ok(());
        };
        let Some(form) = session.refresh_form() else {
            return Ok(());
        };
        let url = self.config.token_url();
        let response = self
            .agent
            .post(&url)
            .set("Content-Type", "application/x-www-form-urlencoded")
            .set("Accept", "application/json")
            .send_string(&form);
        match response {
            Ok(response) => {
                let status = response.status();
                let text = match read_text_response(response) {
                    Ok(text) => text,
                    Err(error) => {
                        log_http("POST", &url, &HttpLogOutcome::Error(error.to_string()));
                        return Err(error);
                    }
                };
                log_http(
                    "POST",
                    &url,
                    &HttpLogOutcome::Response {
                        status,
                        bytes: text.len(),
                    },
                );
                let Some(access_token) = json_string(&text, "access_token") else {
                    return Err(ApiError::Parse(format!(
                        "token response has no access_token: {}",
                        truncate(&text, 200)
                    )));
                };
                let refresh_token = json_string(&text, "refresh_token");
                let expires_in = json_number(&text, "expires_in").map(|n| n as u64);
                session.store_response(access_token, refresh_token, expires_in);
                Ok(())
            }
            Err(ureq::Error::Status(status, response)) => {
                let body = read_text_response(response).unwrap_or_default();
                log_http(
                    "POST",
                    &url,
                    &HttpLogOutcome::Response {
                        status,
                        bytes: body.len(),
                    },
                );
                Err(status_error(status, &body))
            }
            Err(ureq::Error::Transport(error)) => {
                log_http("POST", &url, &HttpLogOutcome::Error(error.to_string()));
                Err(ApiError::Network(error.to_string()))
            }
        }
    }

    /// Refreshes ahead of time when the access token is (nearly) expired.
    fn prepare_auth(&self) -> Result<(), ApiError> {
        if let Some(session) = self.config.oauth()
            && session.should_refresh(super::config::now())
        {
            self.refresh_oauth()?;
        }
        Ok(())
    }

    fn request(
        &self,
        method: &str,
        path: &str,
        body: Option<&str>,
        needs_auth: bool,
    ) -> Result<String, ApiError> {
        if needs_auth && !self.config.has_auth() {
            return Err(ApiError::MissingToken);
        }
        self.prepare_auth()?;
        if needs_auth && self.config.effective_token().is_none() {
            return Err(ApiError::MissingToken);
        }
        let result = self.send(method, path, body);
        match result {
            // The server rejected the token: renew it once and repeat the request.
            Err(ApiError::Unauthorized { .. }) if self.can_refresh() => {
                self.refresh_oauth()?;
                self.send(method, path, body)
            }
            other => other,
        }
    }

    /// Like [`OsmApi::request`], but keeps the body as bytes. Map downloads use
    /// this so a large XML document never has to become a `String` first.
    fn request_bytes(&self, method: &str, path: &str) -> Result<Vec<u8>, ApiError> {
        self.prepare_auth()?;
        let result = self.send_bytes(method, path, None);
        match result {
            Err(ApiError::Unauthorized { .. }) if self.can_refresh() => {
                self.refresh_oauth()?;
                self.send_bytes(method, path, None)
            }
            other => other,
        }
    }

    fn send(&self, method: &str, path: &str, body: Option<&str>) -> Result<String, ApiError> {
        let (status, bytes) = self.send_raw(method, path, body)?;
        let text = String::from_utf8_lossy(&bytes).into_owned();
        if (200..300).contains(&status) {
            Ok(text)
        } else {
            Err(status_error(status, &text))
        }
    }

    fn send_bytes(
        &self,
        method: &str,
        path: &str,
        body: Option<&str>,
    ) -> Result<Vec<u8>, ApiError> {
        let (status, bytes) = self.send_raw(method, path, body)?;
        if (200..300).contains(&status) {
            Ok(bytes)
        } else {
            let text = String::from_utf8_lossy(&bytes);
            Err(status_error(status, &text))
        }
    }

    /// Sends one request and reads the body with the shared byte bound. The
    /// status is returned unchanged so both the text and the bytes callers can
    /// apply their own policy.
    fn send_raw(
        &self,
        method: &str,
        path: &str,
        body: Option<&str>,
    ) -> Result<(u16, Vec<u8>), ApiError> {
        let url = self.config.url(path);
        let mut request = match method {
            "GET" => self.agent.get(&url),
            "POST" => self.agent.post(&url),
            "PUT" => self.agent.put(&url),
            other => {
                return Err(ApiError::InvalidArgument(format!(
                    "unsupported HTTP method {other}"
                )));
            }
        };
        request = request.set("Accept", "application/xml, text/xml, text/plain");
        if let Some(token) = self.config.effective_token() {
            request = request.set("Authorization", &format!("Bearer {token}"));
        }
        let result = match body {
            Some(body) => request
                .set("Content-Type", "text/xml; charset=utf-8")
                .send_string(body),
            None => request.call(),
        };
        let response = match result {
            Ok(response) => response,
            Err(ureq::Error::Status(_, response)) => response,
            Err(ureq::Error::Transport(error)) => {
                log_http(method, &url, &HttpLogOutcome::Error(error.to_string()));
                return Err(ApiError::Network(error.to_string()));
            }
        };
        match super::read_response_body(response, super::MAX_RESPONSE_BYTES) {
            Ok((status, bytes)) => {
                log_http(
                    method,
                    &url,
                    &HttpLogOutcome::Response {
                        status,
                        bytes: bytes.len(),
                    },
                );
                Ok((status, bytes))
            }
            Err(error) => {
                log_http(method, &url, &HttpLogOutcome::Error(error.to_string()));
                Err(match error {
                    super::ResponseBodyError::TooLarge { limit } => {
                        ApiError::ResponseTooLarge { limit }
                    }
                    super::ResponseBodyError::Io(message) => ApiError::Network(message),
                })
            }
        }
    }
}

/// Reads a small textual response (the OAuth token endpoint) with the shared
/// byte bound and decodes it lossily, so it cannot fail on the `into_string`
/// 10 MiB limit.
fn read_text_response(response: ureq::Response) -> Result<String, ApiError> {
    let (_, bytes) = super::read_response_body(response, super::MAX_RESPONSE_BYTES).map_err(
        |error| match error {
            super::ResponseBodyError::TooLarge { limit } => ApiError::ResponseTooLarge { limit },
            super::ResponseBodyError::Io(message) => ApiError::Network(message),
        },
    )?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// Minimal JSON string lookup for the OAuth token response.
fn json_string(body: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let start = body.find(&needle)? + needle.len();
    let rest = body[start..].trim_start().strip_prefix(':')?.trim_start();
    let rest = rest.strip_prefix('"')?;
    let mut out = String::new();
    let mut chars = rest.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => return Some(out),
            '\\' => match chars.next()? {
                'n' => out.push('\n'),
                't' => out.push('\t'),
                'r' => out.push('\r'),
                'u' => {
                    let hex: String = chars.by_ref().take(4).collect();
                    out.push(char::from_u32(u32::from_str_radix(&hex, 16).ok()?)?);
                }
                other => out.push(other),
            },
            other => out.push(other),
        }
    }
    None
}

/// Minimal JSON number lookup for the OAuth token response.
fn json_number(body: &str, key: &str) -> Option<f64> {
    let needle = format!("\"{key}\"");
    let start = body.find(&needle)? + needle.len();
    let rest = body[start..].trim_start().strip_prefix(':')?.trim_start();
    let end = rest
        .find(|c: char| {
            !(c.is_ascii_digit() || c == '.' || c == '-' || c == '+' || c == 'e' || c == 'E')
        })
        .unwrap_or(rest.len());
    rest[..end].parse().ok()
}

fn parse_map_bytes(body: &[u8]) -> Result<DataSet, ApiError> {
    if !body.windows(4).any(|window| window == b"<osm") {
        return Err(ApiError::Parse(
            "map response is not OSM XML (missing <osm>)".into(),
        ));
    }
    if std::str::from_utf8(body).is_err() {
        return Err(ApiError::Parse(
            "map response is not valid UTF-8 OSM XML".into(),
        ));
    }
    Ok(xml::parse_bytes(body))
}

fn validate_bbox(minlat: f64, minlon: f64, maxlat: f64, maxlon: f64) -> Result<(), ApiError> {
    for (name, value, min, max) in [
        ("minlat", minlat, -90.0, 90.0),
        ("maxlat", maxlat, -90.0, 90.0),
        ("minlon", minlon, -180.0, 180.0),
        ("maxlon", maxlon, -180.0, 180.0),
    ] {
        if !value.is_finite() || !(min..=max).contains(&value) {
            return Err(ApiError::InvalidArgument(format!(
                "{name} {value} is outside {min}..{max}"
            )));
        }
    }
    if minlat >= maxlat || minlon >= maxlon {
        return Err(ApiError::InvalidArgument(
            "bbox must have minlat < maxlat and minlon < maxlon".into(),
        ));
    }
    Ok(())
}

fn changeset_xml(tags: &Tags) -> String {
    let mut out = String::new();
    out.push_str("<osm>\n  <changeset>\n");
    for (key, value) in tags.sorted() {
        out.push_str("    <tag k='");
        out.push_str(&escape(key));
        out.push_str("' v='");
        out.push_str(&escape(value));
        out.push_str("' />\n");
    }
    out.push_str("  </changeset>\n</osm>\n");
    out
}

fn parse_capabilities(text: &str) -> Result<Capabilities, ApiError> {
    let mut capabilities = Capabilities::default();
    let mut saw_osm = false;
    let mut scanner = Scanner::new(text);
    while let Some(element) = scanner.next_element() {
        if element.closing {
            continue;
        }
        match element.name {
            "osm" => saw_osm = true,
            "version" => {
                capabilities.minimum_api_version = element.attr("minimum").map(str::to_string);
                capabilities.maximum_api_version = element.attr("maximum").map(str::to_string);
            }
            "area" => {
                capabilities.maximum_area = element.attr("maximum").and_then(|v| v.parse().ok());
            }
            "waynodes" => {
                capabilities.maximum_way_nodes =
                    element.attr("maximum").and_then(|v| v.parse().ok());
            }
            "relationmembers" => {
                capabilities.maximum_relation_members =
                    element.attr("maximum").and_then(|v| v.parse().ok());
            }
            "changesets" => {
                capabilities.maximum_changeset_elements = element
                    .attr("maximum_elements")
                    .and_then(|v| v.parse().ok());
            }
            "timeout" => {
                capabilities.timeout_seconds = element.attr("seconds").and_then(|v| v.parse().ok());
            }
            "status" => {
                capabilities.database_status = element.attr("database").map(str::to_string);
                capabilities.api_status = element.attr("api").map(str::to_string);
                capabilities.gpx_status = element.attr("gpx").map(str::to_string);
            }
            _ => {}
        }
    }
    if !saw_osm {
        return Err(ApiError::Parse(
            "capabilities response is not OSM XML (missing <osm>)".into(),
        ));
    }
    Ok(capabilities)
}

fn status_error(status: u16, body: &str) -> ApiError {
    let message = server_message(body);
    match status {
        401 => ApiError::Unauthorized { message },
        403 => ApiError::Forbidden { message },
        409 => ApiError::Conflict {
            message: conflict_message(body),
            diff: DiffResult::parse_lenient(body),
        },
        _ => ApiError::Api { status, message },
    }
}

/// The server's human-readable error text, from XML `<message>`/`<error>` or plain text.
fn server_message(body: &str) -> String {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return "empty response body".into();
    }
    if trimmed.starts_with('<') {
        if let Some(message) = tag_text(trimmed, "message") {
            return truncate(&message, 2000);
        }
        if let Some(error) = tag_text(trimmed, "error") {
            return truncate(&error, 2000);
        }
        return truncate(trimmed, 2000);
    }
    truncate(trimmed, 2000)
}

fn conflict_message(body: &str) -> Option<String> {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with('<') {
        tag_text(trimmed, "message")
            .or_else(|| tag_text(trimmed, "error"))
            .map(|message| truncate(&message, 2000))
    } else {
        Some(truncate(trimmed, 2000))
    }
}

fn tag_text(xml: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let start = xml.find(&open)? + open.len();
    let end = xml[start..].find(&format!("</{tag}>"))? + start;
    let text = xml[start..end].trim();
    (!text.is_empty()).then(|| xml::unescape(text))
}

fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const CAPABILITIES: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<osm version="0.6" generator="openstreetmap-website">
  <api>
    <version minimum="0.6" maximum="0.6"/>
    <area maximum="0.25"/>
    <tracepoints per_page="5000"/>
    <waynodes maximum="2000"/>
    <relationmembers maximum="32000"/>
    <changesets maximum_elements="10000"/>
    <timeout seconds="300"/>
    <status database="online" api="online" gpx="offline"/>
  </api>
</osm>"#;

    #[test]
    fn parses_capabilities() {
        let capabilities = parse_capabilities(CAPABILITIES).unwrap();
        assert_eq!(capabilities.minimum_api_version.as_deref(), Some("0.6"));
        assert_eq!(capabilities.maximum_api_version.as_deref(), Some("0.6"));
        assert_eq!(capabilities.maximum_area, Some(0.25));
        assert_eq!(capabilities.maximum_way_nodes, Some(2000));
        assert_eq!(capabilities.maximum_relation_members, Some(32000));
        assert_eq!(capabilities.maximum_changeset_elements, Some(10000));
        assert_eq!(capabilities.timeout_seconds, Some(300));
        assert_eq!(capabilities.database_status.as_deref(), Some("online"));
        assert_eq!(capabilities.api_status.as_deref(), Some("online"));
        assert_eq!(capabilities.gpx_status.as_deref(), Some("offline"));
    }

    #[test]
    fn rejects_non_capabilities_xml() {
        assert!(matches!(
            parse_capabilities("<html><body>nope</body></html>"),
            Err(ApiError::Parse(_))
        ));
    }

    #[test]
    fn validates_bbox() {
        assert!(validate_bbox(10.0, 20.0, 11.0, 21.0).is_ok());
        assert!(validate_bbox(11.0, 20.0, 10.0, 21.0).is_err());
        assert!(validate_bbox(10.0, 20.0, 11.0, 181.0).is_err());
        assert!(validate_bbox(f64::NAN, 20.0, 11.0, 21.0).is_err());
    }

    #[test]
    fn requests_log_the_status_and_identify_rosm() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buffer = [0u8; 4096];
            let read = stream.read(&mut buffer).unwrap();
            let request = String::from_utf8_lossy(&buffer[..read]).into_owned();
            stream
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello",
                )
                .unwrap();
            request
        });
        let config = ApiConfig::new(format!("http://127.0.0.1:{port}/api/0.6"))
            .with_token("secret-token");
        let api = OsmApi::new(config);
        let (result, lines) =
            crate::api::capture_http_log(|| api.download_map(1.0, 2.0, 3.0, 4.0));
        let request = server.join().unwrap();
        assert!(result.is_err(), "hello is not OSM XML");
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(lines[0].contains("HTTP GET http://127.0.0.1:"), "{}", lines[0]);
        assert!(lines[0].contains("-> 200 OK (5 bytes)"), "{}", lines[0]);
        assert!(!lines[0].contains("secret-token"), "{}", lines[0]);
        let request = request.to_ascii_lowercase();
        assert!(request.contains("user-agent: rosm/"), "{request}");
        assert!(
            request.contains("authorization: bearer secret-token"),
            "{request}"
        );
    }

    #[test]
    fn changeset_xml_escapes_tags() {
        let mut tags = Tags::new();
        tags.put("comment", "A & B <survey>");
        let xml = changeset_xml(&tags);
        assert!(xml.contains("<tag k='comment' v='A &amp; B &lt;survey&gt;' />"));
    }
}
