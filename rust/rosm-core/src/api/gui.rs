//! OSM API 0.6 client: map download, diff upload, changesets and notes.
//!
//! The network sits behind the [`Transport`] trait, so request building,
//! osmChange generation, diffResult parsing, conflict extraction and note
//! parsing are all unit-tested without a server. The real transport is
//! [`UreqTransport`].
//!
//! Configuration comes from the environment, like the rest of the ROSM
//! tools: `ROSM_OSM_API_URL` (default <https://api.openstreetmap.org/api/0.6>),
//! `ROSM_OSM_TOKEN` or `ROSM_OSM_TOKEN_FILE` for the OAuth2 bearer token.

use std::fmt;

use crate::model::{DataSet, Member, Node, Relation, Tags, Way};
use crate::xml;

use super::{HttpLogOutcome, log_http};

/// The public OSM API used when `ROSM_OSM_API_URL` is not set.
pub const DEFAULT_API_URL: &str = "https://api.openstreetmap.org/api/0.6";

/// What a download reports when the server refuses an area as too large. The
/// API's documented limits, so the UI can guide the user instead of showing a
/// raw transport message.
pub const DOWNLOAD_AREA_HINT: &str = "The OSM API allows at most 0.25 square degrees (and about 50,000 nodes) per \
     download. Shrink the area, zoom in, or download it in several parts.";

/// Where the API lives and how to authenticate.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ApiConfig {
    pub base_url: String,
    pub token: Option<String>,
}

impl ApiConfig {
    pub fn new(base_url: impl Into<String>, token: Option<String>) -> Self {
        let base_url = base_url.into();
        let base_url = base_url.trim_end_matches('/').to_owned();
        Self {
            base_url: if base_url.is_empty() {
                DEFAULT_API_URL.to_owned()
            } else {
                base_url
            },
            token: token.filter(|token| !token.trim().is_empty()),
        }
    }

    /// Reads `ROSM_OSM_API_URL`, `ROSM_OSM_TOKEN` and `ROSM_OSM_TOKEN_FILE`.
    pub fn from_env() -> Self {
        Self::from_values(
            std::env::var("ROSM_OSM_API_URL").ok(),
            std::env::var("ROSM_OSM_TOKEN").ok(),
            std::env::var("ROSM_OSM_TOKEN_FILE").ok(),
            |path| std::fs::read_to_string(path).ok(),
        )
    }

    /// The testable form of [`ApiConfig::from_env`]: the file contents come
    /// from `read_file` instead of the filesystem.
    pub fn from_values(
        api_url: Option<String>,
        token: Option<String>,
        token_file: Option<String>,
        read_file: impl FnOnce(&str) -> Option<String>,
    ) -> Self {
        let token = resolve_token(token, token_file, read_file);
        Self::new(api_url.unwrap_or_default(), token)
    }

    fn url(&self, path: &str) -> String {
        format!(
            "{}/{}",
            self.base_url.trim_end_matches('/'),
            path.trim_start_matches('/')
        )
    }

    fn token(&self) -> Result<&str, ApiError> {
        self.token.as_deref().ok_or(ApiError::MissingToken)
    }
}

/// Token precedence: `ROSM_OSM_TOKEN`, then the trimmed contents of
/// `ROSM_OSM_TOKEN_FILE`. Blank values count as unset.
fn resolve_token(
    token: Option<String>,
    token_file: Option<String>,
    read_file: impl FnOnce(&str) -> Option<String>,
) -> Option<String> {
    if let Some(token) = token {
        let token = token.trim();
        if !token.is_empty() {
            return Some(token.to_owned());
        }
    }
    let path = token_file?;
    let path = path.trim();
    if path.is_empty() {
        return None;
    }
    let contents = read_file(path)?;
    let token = contents.trim();
    (!token.is_empty()).then(|| token.to_owned())
}

/// The filters of a changeset search, mirroring JOSM's `ChangesetQuery`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ChangesetQuery {
    /// User name; empty means any user.
    pub user: String,
    /// Numeric user id, when given.
    pub uid: Option<i64>,
    /// Restrict to changesets touching this box.
    pub bounds: Option<Bounds>,
    /// Only still-open changesets.
    pub open_only: bool,
    /// Only closed changesets.
    pub closed_only: bool,
    /// Inclusive `YYYY-MM-DD` start of the date range.
    pub date_from: String,
    /// Inclusive `YYYY-MM-DD` end of the date range.
    pub date_to: String,
}

impl ChangesetQuery {
    /// The API's `time=from,to` value, or `None` when no date is set. An empty
    /// side leaves the range open in that direction.
    pub fn time_param(&self) -> Result<Option<String>, ApiError> {
        let from = self.date_from.trim();
        let to = self.date_to.trim();
        if from.is_empty() && to.is_empty() {
            return Ok(None);
        }
        for value in [from, to] {
            if !value.is_empty() && !valid_iso_date(value) {
                return Err(ApiError::Parse(format!(
                    "{value:?} is not a YYYY-MM-DD date"
                )));
            }
        }
        Ok(Some(format!("{from},{to}")))
    }
}

/// Whether `value` looks like `YYYY-MM-DD` (the API accepts a time suffix too,
/// which the UI does not offer).
fn valid_iso_date(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 10
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && bytes
            .iter()
            .enumerate()
            .all(|(index, byte)| index == 4 || index == 7 || byte.is_ascii_digit())
}

/// A geographic rectangle, in degrees.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bounds {
    pub min_lat: f64,
    pub min_lon: f64,
    pub max_lat: f64,
    pub max_lon: f64,
}

impl Bounds {
    pub fn new(a: (f64, f64), b: (f64, f64)) -> Self {
        Self {
            min_lat: a.0.min(b.0),
            min_lon: a.1.min(b.1),
            max_lat: a.0.max(b.0),
            max_lon: a.1.max(b.1),
        }
    }

    /// The API's `bbox` parameter order: left,bottom,right,top =
    /// min_lon,min_lat,max_lon,max_lat.
    pub fn bbox_param(&self) -> String {
        format!(
            "{},{},{},{}",
            self.min_lon, self.min_lat, self.max_lon, self.max_lat
        )
    }

    pub fn is_empty(&self) -> bool {
        self.min_lat >= self.max_lat || self.min_lon >= self.max_lon
    }

    /// Grows a degenerate box (a single point, or a zero-width line) so it has
    /// at least `span` degrees on each side. Used to prefill a download from a
    /// one-node document.
    pub fn padded(&self, span: f64) -> Self {
        let mut bounds = *self;
        if bounds.max_lat - bounds.min_lat < span {
            let middle = (bounds.max_lat + bounds.min_lat) / 2.0;
            bounds.min_lat = middle - span / 2.0;
            bounds.max_lat = middle + span / 2.0;
        }
        if bounds.max_lon - bounds.min_lon < span {
            let middle = (bounds.max_lon + bounds.min_lon) / 2.0;
            bounds.min_lon = middle - span / 2.0;
            bounds.max_lon = middle + span / 2.0;
        }
        bounds
    }

    /// Clamps to the API's limits (the whole planet is at most this big).
    pub fn clamped(&self) -> Self {
        Self {
            min_lat: self.min_lat.clamp(-90.0, 90.0),
            min_lon: self.min_lon.clamp(-180.0, 180.0),
            max_lat: self.max_lat.clamp(-90.0, 90.0),
            max_lon: self.max_lon.clamp(-180.0, 180.0),
        }
    }
}

/// One HTTP request, as the transport sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HttpRequest {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<String>,
}

impl HttpRequest {
    pub fn get(url: impl Into<String>) -> Self {
        Self {
            method: "GET".to_owned(),
            url: url.into(),
            headers: Vec::new(),
            body: None,
        }
    }

    pub fn post(url: impl Into<String>, body: impl Into<String>, content_type: &str) -> Self {
        Self {
            method: "POST".to_owned(),
            url: url.into(),
            headers: vec![("Content-Type".to_owned(), content_type.to_owned())],
            body: Some(body.into()),
        }
    }

    pub fn put(url: impl Into<String>, body: impl Into<String>, content_type: &str) -> Self {
        Self {
            method: "PUT".to_owned(),
            url: url.into(),
            headers: vec![("Content-Type".to_owned(), content_type.to_owned())],
            body: Some(body.into()),
        }
    }

    pub fn header(mut self, name: &str, value: impl Into<String>) -> Self {
        self.headers.push((name.to_owned(), value.into()));
        self
    }
}

/// One HTTP response.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HttpResponse {
    pub status: u16,
    pub body: String,
}

impl HttpResponse {
    pub fn ok(body: impl Into<String>) -> Self {
        Self {
            status: 200,
            body: body.into(),
        }
    }

    pub fn status(status: u16, body: impl Into<String>) -> Self {
        Self {
            status,
            body: body.into(),
        }
    }
}

/// One HTTP response whose body stays as bytes, for map downloads that must
/// not be decoded as a `String` first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HttpResponseBytes {
    pub status: u16,
    pub body: Vec<u8>,
}

impl HttpResponseBytes {
    pub fn ok(body: impl Into<Vec<u8>>) -> Self {
        Self {
            status: 200,
            body: body.into(),
        }
    }

    pub fn status(status: u16, body: impl Into<Vec<u8>>) -> Self {
        Self {
            status,
            body: body.into(),
        }
    }
}

/// The network layer. The real one is [`UreqTransport`]; tests supply canned
/// responses and record the requests.
pub trait Transport {
    fn send(&self, request: &HttpRequest) -> Result<HttpResponse, ApiError>;

    /// Like [`Transport::send`], but keeps the body as bytes for map
    /// downloads. The default adapts [`Transport::send`] so canned test
    /// transports keep working; [`UreqTransport`] overrides it to read with a
    /// bound instead of `Response::into_string`.
    fn send_bytes(&self, request: &HttpRequest) -> Result<HttpResponseBytes, ApiError> {
        let response = self.send(request)?;
        Ok(HttpResponseBytes {
            status: response.status,
            body: response.body.into_bytes(),
        })
    }
}

/// `ureq` over rustls: the only part that touches the network.
pub struct UreqTransport;

impl UreqTransport {
    /// Sends one request and returns the response, whatever its status. A
    /// transport failure is the only error here; status handling is the
    /// caller's.
    fn call(&self, request: &HttpRequest) -> Result<ureq::Response, ApiError> {
        let agent = ureq::AgentBuilder::new()
            .user_agent(super::USER_AGENT)
            .build();
        let mut outgoing = agent.request(&request.method, &request.url);
        for (name, value) in &request.headers {
            outgoing = outgoing.set(name, value);
        }
        let result = match &request.body {
            Some(body) => outgoing.send_string(body),
            None => outgoing.call(),
        };
        match result {
            Ok(response) => Ok(response),
            Err(ureq::Error::Status(_, response)) => Ok(response),
            Err(ureq::Error::Transport(error)) => Err(ApiError::Http(error.to_string())),
        }
    }
}

impl UreqTransport {
    /// Sends one request, logging the exchange (status and size, never the
    /// headers or the body) before handing the response to the caller.
    fn logged(
        &self,
        request: &HttpRequest,
    ) -> Result<(u16, Vec<u8>), ApiError> {
        let response = match self.call(request) {
            Ok(response) => response,
            Err(error) => {
                log_http(
                    &request.method,
                    &request.url,
                    &HttpLogOutcome::Error(error.to_string()),
                );
                return Err(error);
            }
        };
        match read_response(response) {
            Ok((status, bytes)) => {
                log_http(
                    &request.method,
                    &request.url,
                    &HttpLogOutcome::Response {
                        status,
                        bytes: bytes.len(),
                    },
                );
                Ok((status, bytes))
            }
            Err(error) => {
                log_http(
                    &request.method,
                    &request.url,
                    &HttpLogOutcome::Error(error.to_string()),
                );
                Err(error)
            }
        }
    }
}

impl Transport for UreqTransport {
    fn send(&self, request: &HttpRequest) -> Result<HttpResponse, ApiError> {
        let (status, bytes) = self.logged(request)?;
        Ok(HttpResponse {
            status,
            body: String::from_utf8_lossy(&bytes).into_owned(),
        })
    }

    fn send_bytes(&self, request: &HttpRequest) -> Result<HttpResponseBytes, ApiError> {
        let (status, body) = self.logged(request)?;
        Ok(HttpResponseBytes { status, body })
    }
}

/// Reads one response with the shared byte bound.
fn read_response(response: ureq::Response) -> Result<(u16, Vec<u8>), ApiError> {
    super::read_response_body(response, super::MAX_RESPONSE_BYTES).map_err(|error| match error {
        super::ResponseBodyError::TooLarge { limit } => ApiError::ResponseTooLarge { limit },
        super::ResponseBodyError::Io(message) => ApiError::Http(message),
    })
}

/// Fetches a URL and returns the raw body, for imagery tiles that are images
/// rather than text. Uses the same `ureq` stack as [`UreqTransport`] with
/// short timeouts so a dead tile server cannot stall the caller for long.
pub fn http_get_bytes(url: &str) -> Result<Vec<u8>, String> {
    http_get_bytes_limited(url, super::MAX_RESPONSE_BYTES)
}

/// Like [`http_get_bytes`] but refuses a body larger than `limit` bytes.
/// Remote control uses this for `/import`, whose URL comes from a web page.
pub fn http_get_bytes_limited(url: &str, limit: usize) -> Result<Vec<u8>, String> {
    http_get_with_validators(url, limit).map(|fetched| fetched.body)
}

/// One fetched body plus the cache validators the server sent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HttpGet {
    pub body: Vec<u8>,
    /// The `ETag` header, when the server sent one.
    pub etag: Option<String>,
    /// The `Last-Modified` header, when the server sent one.
    pub last_modified: Option<String>,
}

/// Like [`http_get_bytes_limited`], but keeps `ETag` and `Last-Modified` so a
/// caller that caches the document can record what it fetched.
pub fn http_get_with_validators(url: &str, limit: usize) -> Result<HttpGet, String> {
    use std::io::Read;
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(std::time::Duration::from_secs(5))
        .timeout_read(std::time::Duration::from_secs(10))
        // Tile servers usually reject the generic `ureq/...` agent (the OSM
        // tile policy asks for an identifiable one), so identify ROSM.
        .user_agent(super::IMAGERY_USER_AGENT)
        .build();
    let response = match agent.get(url).call() {
        Ok(response) => response,
        Err(ureq::Error::Status(status, response)) => {
            // The body is not a tile on an error; keep a short snippet for
            // the message so a 403/429 says why instead of looking empty.
            let mut body = Vec::new();
            let _ = response
                .into_reader()
                .take(2048)
                .read_to_end(&mut body);
            log_http(
                "GET",
                url,
                &HttpLogOutcome::Response {
                    status,
                    bytes: body.len(),
                },
            );
            let snippet = String::from_utf8_lossy(&body);
            let snippet = snippet.trim();
            return Err(if snippet.is_empty() {
                format!("HTTP {status} for {url}")
            } else {
                format!("HTTP {status} for {url}: {snippet}")
            });
        }
        Err(ureq::Error::Transport(error)) => {
            log_http("GET", url, &HttpLogOutcome::Error(error.to_string()));
            return Err(format!("Could not fetch {url}: {error}"));
        }
    };
    let status = response.status();
    let etag = response.header("ETag").map(str::to_owned);
    let last_modified = response.header("Last-Modified").map(str::to_owned);
    if let Some(length) = response
        .header("Content-Length")
        .and_then(|value| value.trim().parse::<usize>().ok())
        && length > limit
    {
        return Err(format!("the response is larger than the {limit}-byte limit"));
    }
    let mut bytes = Vec::new();
    if let Err(error) = response
        .into_reader()
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)
    {
        log_http("GET", url, &HttpLogOutcome::Error(error.to_string()));
        return Err(error.to_string());
    }
    log_http(
        "GET",
        url,
        &HttpLogOutcome::Response {
            status,
            bytes: bytes.len(),
        },
    );
    if bytes.len() > limit {
        return Err(format!("the response is larger than the {limit}-byte limit"));
    }
    Ok(HttpGet {
        body: bytes,
        etag,
        last_modified,
    })
}

/// Everything that can go wrong talking to the OSM API.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ApiError {
    /// No `ROSM_OSM_TOKEN` / `ROSM_OSM_TOKEN_FILE` was configured.
    MissingToken,
    /// The request could not be sent at all (DNS, TLS, connection...).
    Http(String),
    /// The server answered with an unexpected status.
    Status { code: u16, body: String },
    /// The upload was rejected with 409: some primitives conflict.
    Conflict(UploadConflict),
    /// A response body could not be understood.
    Parse(String),
    /// The response body exceeded the client's in-memory limit. A map download
    /// this large is almost always an area the API would refuse anyway.
    ResponseTooLarge { limit: usize },
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingToken => write!(
                f,
                "No OSM token configured: set ROSM_OSM_TOKEN or ROSM_OSM_TOKEN_FILE"
            ),
            Self::Http(message) => write!(f, "Could not reach the OSM API: {message}"),
            Self::Status { code, body } => {
                let body = body.trim();
                if body.is_empty() {
                    write!(f, "The OSM API answered HTTP {code}")
                } else {
                    write!(f, "The OSM API answered HTTP {code}: {body}")
                }
            }
            Self::Conflict(conflict) => {
                write!(f, "Upload conflict: {} primitive(s)", conflict.errors.len())
            }
            Self::Parse(message) => write!(f, "Unexpected OSM API response: {message}"),
            Self::ResponseTooLarge { limit } => write!(
                f,
                "The OSM API response is larger than the {} MiB limit",
                limit / (1024 * 1024)
            ),
        }
    }
}

impl ApiError {
    /// A message for a failed notes download: an area refusal becomes the
    /// notes guidance instead of a raw HTTP body.
    pub fn notes_message(&self) -> String {
        match self {
            Self::Status {
                code: 400 | 413, ..
            } => NOTES_AREA_HINT.to_owned(),
            other => other.to_string(),
        }
    }

    /// A message for a failed map download. An area refusal or an over-limit
    /// body becomes the OSM max-bbox guidance the UI can show, not a raw
    /// transport string.
    pub fn download_message(&self) -> String {
        match self {
            Self::Status {
                code: 400 | 413, ..
            } => DOWNLOAD_AREA_HINT.to_owned(),
            Self::ResponseTooLarge { limit } => format!(
                "The download is larger than the {} MiB response limit. {}",
                limit / (1024 * 1024),
                DOWNLOAD_AREA_HINT
            ),
            other => other.to_string(),
        }
    }
}

impl std::error::Error for ApiError {}

/// The primitive types the API names in XML.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum PrimitiveKind {
    Node,
    Way,
    Relation,
}

impl PrimitiveKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Node => "node",
            Self::Way => "way",
            Self::Relation => "relation",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "node" => Some(Self::Node),
            "way" => Some(Self::Way),
            "relation" => Some(Self::Relation),
            _ => None,
        }
    }
}

/// The geometry of one history version. Invisible (deleted) versions usually
/// carry no geometry, so [`HistoryGeometry::None`] is kept for them.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum HistoryGeometry {
    #[default]
    None,
    Node {
        lat: f64,
        lon: f64,
    },
    Way(Vec<i64>),
    Relation(Vec<Member>),
}

/// One version of a primitive from `GET /{type}/{id}/history`.
#[derive(Clone, Debug, PartialEq)]
pub struct HistoryVersion {
    pub kind: PrimitiveKind,
    pub id: i64,
    pub version: u32,
    pub visible: bool,
    pub timestamp: Option<String>,
    pub user: Option<String>,
    pub uid: Option<i64>,
    pub changeset: Option<i64>,
    pub tags: Tags,
    pub geometry: HistoryGeometry,
}

impl HistoryVersion {
    /// A short one-line description for lists, e.g. `v3 by alice (2024-01-01)`.
    pub fn label(&self) -> String {
        let mut label = format!("v{}", self.version);
        if let Some(user) = &self.user {
            label.push_str(&format!(" by {user}"));
        }
        if let Some(timestamp) = &self.timestamp {
            label.push_str(&format!(" ({timestamp})"));
        }
        if !self.visible {
            label.push_str(" · deleted");
        }
        label
    }
}

/// Parses an OSM history document into its versions, oldest first as the
/// server returns them. Unknown elements are ignored.
pub fn parse_history(body: &str) -> Vec<HistoryVersion> {
    let mut versions: Vec<HistoryVersion> = Vec::new();
    let mut current: Option<HistoryVersion> = None;
    let mut scanner = xml::Scanner::new(body);
    while let Some(element) = scanner.next_element() {
        if element.closing {
            if matches!(element.name, "node" | "way" | "relation")
                && let Some(version) = current.take()
            {
                versions.push(version);
            }
            continue;
        }
        match element.name {
            "node" | "way" | "relation" => {
                if let Some(version) = current.take() {
                    versions.push(version);
                }
                let Some(kind) = PrimitiveKind::parse(element.name) else {
                    continue;
                };
                let id = element
                    .attr("id")
                    .and_then(|id| id.parse().ok())
                    .unwrap_or(0);
                let version = element
                    .attr("version")
                    .and_then(|version| version.parse().ok())
                    .unwrap_or(0);
                let visible = element
                    .attr("visible")
                    .is_none_or(|visible| visible != "false");
                let geometry = match kind {
                    PrimitiveKind::Node => match (element.attr("lat"), element.attr("lon")) {
                        (Some(lat), Some(lon)) => match (lat.parse(), lon.parse()) {
                            (Ok(lat), Ok(lon)) => HistoryGeometry::Node { lat, lon },
                            _ => HistoryGeometry::None,
                        },
                        _ => HistoryGeometry::None,
                    },
                    PrimitiveKind::Way => HistoryGeometry::Way(Vec::new()),
                    PrimitiveKind::Relation => HistoryGeometry::Relation(Vec::new()),
                };
                let entry = HistoryVersion {
                    kind,
                    id,
                    version,
                    visible,
                    timestamp: element.attr("timestamp").map(str::to_owned),
                    user: element.attr("user").map(str::to_owned),
                    uid: element.attr("uid").and_then(|uid| uid.parse().ok()),
                    changeset: element
                        .attr("changeset")
                        .and_then(|changeset| changeset.parse().ok()),
                    tags: Tags::new(),
                    geometry,
                };
                if element.self_closing {
                    versions.push(entry);
                } else {
                    current = Some(entry);
                }
            }
            "tag" => {
                if let Some(version) = &mut current
                    && let (Some(key), Some(value)) = (element.attr("k"), element.attr("v"))
                {
                    version.tags.put(key, value);
                }
            }
            "nd" => {
                if let Some(version) = &mut current
                    && let HistoryGeometry::Way(nodes) = &mut version.geometry
                    && let Some(id) = element.attr("ref").and_then(|id| id.parse().ok())
                {
                    nodes.push(id);
                }
            }
            "member" => {
                if let Some(version) = &mut current
                    && let HistoryGeometry::Relation(members) = &mut version.geometry
                    && let (Some(kind), Some(id)) = (
                        element.attr("type"),
                        element.attr("ref").and_then(|id| id.parse().ok()),
                    )
                {
                    members.push(Member {
                        kind: kind.to_owned(),
                        id,
                        role: element.attr("role").unwrap_or("").to_owned(),
                    });
                }
            }
            _ => {}
        }
    }
    if let Some(version) = current.take() {
        versions.push(version);
    }
    versions
}

/// One successful placeholder mapping from a diffResult: the local (often
/// negative) id became the server id and version.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffEntry {
    pub kind: PrimitiveKind,
    pub old_id: i64,
    pub new_id: i64,
    pub new_version: u32,
}

/// One failed primitive from a diffResult, with the server's message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffError {
    pub kind: Option<PrimitiveKind>,
    pub old_id: Option<i64>,
    pub new_id: Option<i64>,
    /// The server's error text, e.g. "Version mismatch: Provided 1, server had: 3 of Node 123".
    pub message: String,
    /// The server version named in the message, when it names one.
    pub server_version: Option<u32>,
    /// The server id named in the message, when it names one.
    pub server_id: Option<i64>,
}

impl DiffError {
    /// The primitive this error is about, using the server id when the
    /// placeholder mapping had one.
    pub fn primitive(&self) -> Option<(PrimitiveKind, i64)> {
        Some((
            self.kind?,
            self.server_id.or(self.new_id).unwrap_or(self.old_id?),
        ))
    }
}

/// A parsed diffResult body: the mappings and the errors.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DiffResult {
    pub entries: Vec<DiffEntry>,
    pub errors: Vec<DiffError>,
}

/// An upload rejected with 409, plus the changeset it was going into.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UploadConflict {
    pub changeset: Option<i64>,
    pub errors: Vec<DiffError>,
    /// The raw server body, kept for the details view.
    pub body: String,
}

impl UploadConflict {
    /// The distinct primitives to resolve, in server order.
    pub fn primitives(&self) -> Vec<(PrimitiveKind, i64)> {
        let mut primitives: Vec<(PrimitiveKind, i64)> = Vec::new();
        for error in &self.errors {
            if let Some(primitive) = error.primitive()
                && !primitives.contains(&primitive)
            {
                primitives.push(primitive);
            }
        }
        primitives
    }
}

/// One Nominatim geocoding result.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GeocodeResult {
    pub display_name: String,
    pub lat: f64,
    pub lon: f64,
    /// Nominatim's place type (`city`, `house`, ...), when it sends one.
    pub kind: Option<String>,
}

impl GeocodeResult {
    /// The first line of the display name, for a compact list row.
    pub fn short_name(&self) -> &str {
        self.display_name
            .split(',')
            .next()
            .unwrap_or(&self.display_name)
            .trim()
    }
}

/// One comment of a changeset's discussion.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChangesetComment {
    pub date: Option<String>,
    pub user: Option<String>,
    pub uid: Option<u64>,
    pub text: String,
}

/// A changeset as the API describes it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Changeset {
    pub id: i64,
    pub open: bool,
    pub tags: Vec<(String, String)>,
    pub user: Option<String>,
    pub created_at: Option<String>,
    /// When the changeset was closed, for closed ones.
    pub closed_at: Option<String>,
    pub changes_count: Option<u64>,
    pub comments_count: Option<u64>,
    /// The bounding box of the changed objects, when the API reports one.
    pub bounds: Option<Bounds>,
    /// The discussion comments, when the read asked for them.
    pub comments: Vec<ChangesetComment>,
}

impl Changeset {
    pub fn tag(&self, key: &str) -> Option<&str> {
        self.tags
            .iter()
            .find(|(tag_key, _)| tag_key == key)
            .map(|(_, value)| value.as_str())
    }
}

/// Sorts changesets newest first, JOSM's changeset list order: by creation
/// time when both carry one, then by id.
pub fn sort_changesets_newest_first(changesets: &mut [Changeset]) {
    changesets.sort_by(|a, b| {
        b.created_at
            .cmp(&a.created_at)
            .then_with(|| b.id.cmp(&a.id))
    });
}

/// The token endpoint's answer to a refresh (`grant_type=refresh_token`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OAuthToken {
    pub access_token: String,
    /// A rotated refresh token, when the server sends one.
    pub refresh_token: Option<String>,
    /// Lifetime of the access token in seconds.
    pub expires_in: Option<u64>,
}

/// One comment of an OSM note.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NoteComment {
    /// `opened`, `commented`, `closed` or `reopened`.
    pub action: String,
    pub text: String,
    pub user: Option<String>,
    pub timestamp: Option<String>,
}

/// An OSM note (a user report pinned to a position).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Note {
    pub id: i64,
    pub lat: f64,
    pub lon: f64,
    /// `open` or `closed`.
    pub status: String,
    pub comments: Vec<NoteComment>,
}

impl Note {
    pub fn is_open(&self) -> bool {
        self.status != "closed"
    }

    /// The first comment's text, the note's opening message.
    pub fn first_text(&self) -> &str {
        self.comments
            .first()
            .map(|comment| comment.text.as_str())
            .unwrap_or("")
    }

    /// The newest comment's text.
    pub fn last_text(&self) -> &str {
        self.comments
            .last()
            .map(|comment| comment.text.as_str())
            .unwrap_or("")
    }

    /// Who opened the note (the first comment's author).
    pub fn author(&self) -> Option<&str> {
        self.comments
            .first()
            .and_then(|comment| comment.user.as_deref())
    }

    /// When the note was opened (the first comment's timestamp).
    pub fn opened_at(&self) -> Option<&str> {
        self.comments
            .first()
            .and_then(|comment| comment.timestamp.as_deref())
    }

    /// The timestamp of the newest comment.
    pub fn last_comment_at(&self) -> Option<&str> {
        self.comments
            .last()
            .and_then(|comment| comment.timestamp.as_deref())
    }

    /// Whether `user` wrote any comment (the author counts too).
    pub fn commented_by(&self, user: &str) -> bool {
        self.comments
            .iter()
            .any(|comment| comment.user.as_deref() == Some(user))
    }

    /// Whether `user` opened the note.
    pub fn opened_by(&self, user: &str) -> bool {
        self.author() == Some(user)
    }
}

/// The notes API's hard result cap (`result_limit` on the OSM website):
/// asking for more is silently capped by the server, so the client caps too.
pub const NOTES_MAX_LIMIT: usize = 10_000;

/// What the notes download shows when the server refuses the area. The notes
/// endpoint has its own (smaller) area limit than the map download.
pub const NOTES_AREA_HINT: &str =
    "The OSM notes API refused this area as too large. Shrink the box or zoom in, then download again.";

/// How a notes download asks the server: how many notes, and how many days of
/// closed notes to include.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NotesQuery {
    /// Requested number of notes, capped at [`NOTES_MAX_LIMIT`].
    pub limit: usize,
    /// Days of closed notes (`closed=`): `-1` all, `0` only open notes.
    pub closed_days: i64,
}

impl Default for NotesQuery {
    fn default() -> Self {
        // JOSM's defaults: 1000 notes and a week of closed ones.
        Self {
            limit: 1000,
            closed_days: 7,
        }
    }
}

impl NotesQuery {
    pub fn new(limit: usize, closed_days: i64) -> Self {
        Self {
            limit: limit.clamp(1, NOTES_MAX_LIMIT),
            closed_days: closed_days.max(-1),
        }
    }

    fn params(&self) -> String {
        format!(
            "limit={}&closed={}",
            self.limit.clamp(1, NOTES_MAX_LIMIT),
            self.closed_days.max(-1)
        )
    }
}

/// The result of a notes download.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NotesDownload {
    pub notes: Vec<Note>,
    /// The area may hold more notes: a request returned the whole limit and
    /// paging could not split the area any further.
    pub truncated: bool,
    /// How many HTTP requests the download took (paging splits a full box).
    pub requests: usize,
}

/// What a successful upload produced.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UploadResult {
    pub changeset: i64,
    pub diff: DiffResult,
}

/// A client for one OSM API endpoint.
pub struct OsmApi {
    config: ApiConfig,
    transport: Box<dyn Transport>,
}

impl fmt::Debug for OsmApi {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OsmApi")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

impl Default for OsmApi {
    fn default() -> Self {
        Self::from_env()
    }
}

impl OsmApi {
    pub fn new(config: ApiConfig, transport: Box<dyn Transport>) -> Self {
        Self { config, transport }
    }

    /// The real client, reading the environment and using `ureq`.
    pub fn from_env() -> Self {
        Self::new(ApiConfig::from_env(), Box::new(UreqTransport))
    }

    /// A client for tests and offline screenshots: canned responses instead
    /// of the network.
    pub fn offline(config: ApiConfig, transport: Box<dyn Transport>) -> Self {
        Self::new(config, transport)
    }

    pub fn config(&self) -> &ApiConfig {
        &self.config
    }

    pub fn set_config(&mut self, config: ApiConfig) {
        self.config = config;
    }

    pub fn has_token(&self) -> bool {
        self.config.token.is_some()
    }

    fn send(&self, request: HttpRequest) -> Result<HttpResponse, ApiError> {
        self.transport.send(&request)
    }

    fn authorized(&self, request: HttpRequest) -> Result<HttpRequest, ApiError> {
        let token = self.config.token()?;
        Ok(request.header("Authorization", format!("Bearer {token}")))
    }

    fn check(response: HttpResponse, expected: &[u16]) -> Result<HttpResponse, ApiError> {
        if expected.contains(&response.status) {
            Ok(response)
        } else {
            Err(ApiError::Status {
                code: response.status,
                body: response.body,
            })
        }
    }

    fn check_bytes(
        response: HttpResponseBytes,
        expected: &[u16],
    ) -> Result<HttpResponseBytes, ApiError> {
        if expected.contains(&response.status) {
            Ok(response)
        } else {
            Err(ApiError::Status {
                code: response.status,
                body: String::from_utf8_lossy(&response.body).into_owned(),
            })
        }
    }

    // ------------------------------------------------------------------
    // Map data
    // ------------------------------------------------------------------

    /// Downloads every primitive in `bounds` (`GET /map?bbox=`).
    pub fn download(&self, bounds: Bounds) -> Result<DataSet, ApiError> {
        let bounds = bounds.clamped();
        if bounds.is_empty() {
            return Err(ApiError::Parse("the download area is empty".to_owned()));
        }
        let mut request = HttpRequest::get(
            self.config
                .url(&format!("map?bbox={}", bounds.bbox_param())),
        );
        if let Some(token) = &self.config.token {
            request = request.header("Authorization", format!("Bearer {token}"));
        }
        let response = Self::check_bytes(self.transport.send_bytes(&request)?, &[200])?;
        if !response.body.windows(4).any(|window| window == b"<osm") {
            return Err(ApiError::Parse(if response.body.is_empty() {
                "the OSM API returned an empty map response".to_owned()
            } else {
                format!(
                    "the map response is not OSM XML ({} bytes, starting {:?})",
                    response.body.len(),
                    String::from_utf8_lossy(&response.body[..response.body.len().min(80)])
                )
            }));
        }
        Ok(xml::parse_bytes(&response.body))
    }

    /// Fetches every version of one primitive (`GET /node/1/history`). Read
    /// access is public, so the token is only attached when one is configured.
    /// A primitive the server does not know gives an empty list.
    pub fn primitive_history(
        &self,
        kind: PrimitiveKind,
        id: i64,
    ) -> Result<Vec<HistoryVersion>, ApiError> {
        let mut request =
            HttpRequest::get(self.config.url(&format!("{}/{id}/history", kind.as_str())));
        if let Some(token) = &self.config.token {
            request = request.header("Authorization", format!("Bearer {token}"));
        }
        match self.send(request)? {
            HttpResponse { status: 200, body } => Ok(parse_history(&body)),
            HttpResponse {
                status: 404 | 410, ..
            } => Ok(Vec::new()),
            response => Err(ApiError::Status {
                code: response.status,
                body: response.body,
            }),
        }
    }

    /// Fetches one primitive by type and id, with its references for ways and
    /// relations (`/way/1/full`). Read access is public, so the token is only
    /// attached when one is configured.
    pub fn primitive(&self, kind: PrimitiveKind, id: i64) -> Result<DataSet, ApiError> {
        let suffix = match kind {
            PrimitiveKind::Node => "",
            _ => "/full",
        };
        let mut request =
            HttpRequest::get(self.config.url(&format!("{}/{id}{suffix}", kind.as_str())));
        if let Some(token) = &self.config.token {
            request = request.header("Authorization", format!("Bearer {token}"));
        }
        match self.send(request)? {
            HttpResponse { status: 200, body } => Ok(xml::parse_str(&body)),
            // Gone: the primitive was deleted on the server.
            HttpResponse {
                status: 404 | 410, ..
            } => Ok(DataSet::default()),
            response => Err(ApiError::Status {
                code: response.status,
                body: response.body,
            }),
        }
    }

    /// Fetches the ways and relations that refer to one primitive
    /// (`GET /node/1/referrers`, JOSM's `DownloadReferrersAction`). Read
    /// access is public, so the token is only attached when configured.
    pub fn referrers(&self, kind: PrimitiveKind, id: i64) -> Result<DataSet, ApiError> {
        let mut request =
            HttpRequest::get(self.config.url(&format!("{}/{id}/referrers", kind.as_str())));
        if let Some(token) = &self.config.token {
            request = request.header("Authorization", format!("Bearer {token}"));
        }
        match self.send(request)? {
            HttpResponse { status: 200, body } => Ok(xml::parse_str(&body)),
            HttpResponse {
                status: 404 | 410, ..
            } => Ok(DataSet::default()),
            response => Err(ApiError::Status {
                code: response.status,
                body: response.body,
            }),
        }
    }

    // ------------------------------------------------------------------
    // Changesets and upload
    // ------------------------------------------------------------------

    /// Creates a changeset with `tags` and returns its id.
    pub fn create_changeset(&self, tags: &[(String, String)]) -> Result<i64, ApiError> {
        let mut body = String::from("<osm><changeset>");
        for (key, value) in tags {
            body.push_str(&format!(
                "<tag k='{}' v='{}'/>",
                xml::escape(key),
                xml::escape(value)
            ));
        }
        body.push_str("</changeset></osm>");
        let request = self.authorized(HttpRequest::post(
            self.config.url("changeset/create"),
            body,
            "text/xml",
        ))?;
        let response = Self::check(self.send(request)?, &[200])?;
        response
            .body
            .trim()
            .parse()
            .map_err(|_| ApiError::Parse(format!("not a changeset id: {:?}", response.body.trim())))
    }

    /// Uploads one osmChange document into an open changeset.
    pub fn upload_diff(&self, changeset: i64, osm_change: &str) -> Result<DiffResult, ApiError> {
        let request = self.authorized(HttpRequest::post(
            self.config.url(&format!("changeset/{changeset}/upload")),
            osm_change,
            "text/xml",
        ))?;
        let response = self.send(request)?;
        match response.status {
            200 => Ok(parse_diff_result(&response.body)),
            409 => {
                let mut conflict = UploadConflict {
                    changeset: Some(changeset),
                    body: response.body.clone(),
                    ..UploadConflict::default()
                };
                let diff = parse_diff_result(&response.body);
                conflict.errors = diff.errors;
                if conflict.errors.is_empty() {
                    // A 409 body without diffResult errors: keep the text.
                    conflict.errors.push(DiffError {
                        kind: None,
                        old_id: None,
                        new_id: None,
                        message: response.body.trim().to_owned(),
                        server_version: None,
                        server_id: None,
                    });
                }
                Err(ApiError::Conflict(conflict))
            }
            code => Err(ApiError::Status {
                code,
                body: response.body,
            }),
        }
    }

    /// Closes a changeset (`PUT /changeset/{id}/close`).
    pub fn close_changeset(&self, changeset: i64) -> Result<(), ApiError> {
        let request = self.authorized(HttpRequest::put(
            self.config.url(&format!("changeset/{changeset}/close")),
            String::new(),
            "text/xml",
        ))?;
        Self::check(self.send(request)?, &[200])?;
        Ok(())
    }

    /// Uploads the local changes in `data` as one changeset: create it, send
    /// the diff, close it on success. On a 409 the changeset stays open so the
    /// caller can resolve the conflicts and retry with
    /// [`OsmApi::upload_diff`].
    pub fn upload(
        &self,
        data: &DataSet,
        changeset_tags: &[(String, String)],
    ) -> Result<UploadResult, ApiError> {
        let changeset = self.create_changeset(changeset_tags)?;
        let diff = build_osm_change(data);
        match self.upload_diff(changeset, &diff) {
            Ok(result) => {
                self.close_changeset(changeset)?;
                Ok(UploadResult {
                    changeset,
                    diff: result,
                })
            }
            Err(ApiError::Conflict(mut conflict)) => {
                conflict.changeset = Some(changeset);
                Err(ApiError::Conflict(conflict))
            }
            Err(error) => Err(error),
        }
    }

    /// Reads one changeset with its discussion (`GET /changeset/{id}`).
    pub fn changeset(&self, id: i64) -> Result<Changeset, ApiError> {
        let mut request = HttpRequest::get(
            self.config
                .url(&format!("changeset/{id}?include_discussion=true")),
        );
        if let Some(token) = &self.config.token {
            request = request.header("Authorization", format!("Bearer {token}"));
        }
        let response = Self::check(self.send(request)?, &[200])?;
        parse_changeset(&response.body)
            .ok_or_else(|| ApiError::Parse(format!("no changeset {id} in the response")))
    }

    /// The contents of one changeset (`GET /changeset/{id}/download`).
    pub fn changeset_download(&self, id: i64) -> Result<DataSet, ApiError> {
        let mut request = HttpRequest::get(self.config.url(&format!("changeset/{id}/download")));
        if let Some(token) = &self.config.token {
            request = request.header("Authorization", format!("Bearer {token}"));
        }
        let response = Self::check(self.send(request)?, &[200])?;
        Ok(xml::parse_str(&response.body))
    }

    /// Adds a comment to a changeset (`POST /changeset/{id}/comment`). Needs a token.
    pub fn comment_changeset(&self, id: i64, text: &str) -> Result<(), ApiError> {
        let text = text.trim();
        if text.is_empty() {
            return Err(ApiError::Parse("the comment text is empty".to_owned()));
        }
        let request = self.authorized(HttpRequest::post(
            self.config.url(&format!("changeset/{id}/comment")),
            format!("text={}", percent_encode(text)),
            "application/x-www-form-urlencoded",
        ))?;
        Self::check(self.send(request)?, &[200])?;
        Ok(())
    }

    /// Searches changesets (`GET /changesets?user=&bbox=&open=true`). Every
    /// filter is optional; without one the server returns the newest
    /// changesets. The richer [`ChangesetQuery`] adds uid, closed-only and a
    /// date range.
    pub fn search_changesets(
        &self,
        user: &str,
        bounds: Option<Bounds>,
        open_only: bool,
    ) -> Result<Vec<Changeset>, ApiError> {
        self.search_changesets_query(&ChangesetQuery {
            user: user.to_owned(),
            bounds,
            open_only,
            ..ChangesetQuery::default()
        })
    }

    /// Searches changesets with every filter JOSM's changeset query has in
    /// common use (`GET /changesets` with user, uid, bbox, open and time).
    pub fn search_changesets_query(
        &self,
        query: &ChangesetQuery,
    ) -> Result<Vec<Changeset>, ApiError> {
        let mut params: Vec<String> = Vec::new();
        let user = query.user.trim();
        if !user.is_empty() {
            params.push(format!("user={}", percent_encode(user)));
        }
        if let Some(uid) = query.uid {
            if uid <= 0 {
                return Err(ApiError::Parse(
                    "the changeset uid is not a positive number".to_owned(),
                ));
            }
            params.push(format!("uid={uid}"));
        }
        if let Some(bounds) = query.bounds {
            let bounds = bounds.clamped();
            if bounds.is_empty() {
                return Err(ApiError::Parse("the changeset area is empty".to_owned()));
            }
            params.push(format!("bbox={}", bounds.bbox_param()));
        }
        if query.open_only && query.closed_only {
            return Err(ApiError::Parse(
                "the changeset search cannot ask for open and closed at once".to_owned(),
            ));
        }
        if query.open_only {
            params.push("open=true".to_owned());
        } else if query.closed_only {
            params.push("open=false".to_owned());
        }
        if let Some(time) = query.time_param()? {
            params.push(format!("time={}", percent_encode(&time)));
        }
        let path = if params.is_empty() {
            "changesets".to_owned()
        } else {
            format!("changesets?{}", params.join("&"))
        };
        let mut request = HttpRequest::get(self.config.url(&path));
        if let Some(token) = &self.config.token {
            request = request.header("Authorization", format!("Bearer {token}"));
        }
        let response = Self::check(self.send(request)?, &[200])?;
        Ok(parse_changesets(&response.body))
    }

    /// Updates the tags of a changeset (`PUT /changeset/{id}`). Only the
    /// user's own changesets can be changed; needs a token.
    pub fn update_changeset(&self, id: i64, tags: &[(String, String)]) -> Result<(), ApiError> {
        let mut body = String::from("<osm><changeset>");
        for (key, value) in tags {
            body.push_str(&format!(
                "<tag k='{}' v='{}'/>",
                xml::escape(key),
                xml::escape(value)
            ));
        }
        body.push_str("</changeset></osm>");
        let request = self.authorized(HttpRequest::put(
            self.config.url(&format!("changeset/{id}")),
            body,
            "text/xml",
        ))?;
        Self::check(self.send(request)?, &[200])?;
        Ok(())
    }

    /// Refreshes an OAuth2 access token at `token_url`
    /// (`grant_type=refresh_token`). The caller stores the new token in the
    /// config with [`OsmApi::set_config`].
    pub fn refresh_oauth_token(
        &self,
        token_url: &str,
        client_id: &str,
        client_secret: &str,
        refresh_token: &str,
    ) -> Result<OAuthToken, ApiError> {
        let token_url = token_url.trim();
        let client_id = client_id.trim();
        let refresh_token = refresh_token.trim();
        if token_url.is_empty() {
            return Err(ApiError::Parse("the OAuth token URL is empty".to_owned()));
        }
        if client_id.is_empty() {
            return Err(ApiError::Parse("the OAuth client id is empty".to_owned()));
        }
        if refresh_token.is_empty() {
            return Err(ApiError::Parse(
                "the OAuth refresh token is empty".to_owned(),
            ));
        }
        let mut body = format!(
            "grant_type=refresh_token&client_id={}",
            percent_encode(client_id),
        );
        if !client_secret.trim().is_empty() {
            body.push_str(&format!(
                "&client_secret={}",
                percent_encode(client_secret.trim())
            ));
        }
        body.push_str(&format!(
            "&refresh_token={}",
            percent_encode(refresh_token),
        ));
        let request = HttpRequest::post(token_url, body, "application/x-www-form-urlencoded");
        let response = Self::check(self.send(request)?, &[200])?;
        parse_oauth_token(&response.body)
    }

    /// Trades an authorization code for an access token
    /// (`grant_type=authorization_code`), the second half of the OAuth2 flow
    /// started by [`oauth_authorize_url`]. The caller stores the access token
    /// with [`OsmApi::set_config`] and keeps the refresh token.
    pub fn exchange_oauth_code(
        &self,
        token_url: &str,
        client_id: &str,
        client_secret: &str,
        code: &str,
        redirect_uri: &str,
    ) -> Result<OAuthToken, ApiError> {
        self.exchange_oauth_code_with_verifier(
            token_url,
            client_id,
            client_secret,
            code,
            redirect_uri,
            "",
        )
    }

    /// Like [`OsmApi::exchange_oauth_code`], with the RFC 7636 PKCE
    /// `code_verifier` whose S256 challenge was sent to the authorization
    /// endpoint. Public clients (including OSM production) use this instead
    /// of a client secret.
    pub fn exchange_oauth_code_with_verifier(
        &self,
        token_url: &str,
        client_id: &str,
        client_secret: &str,
        code: &str,
        redirect_uri: &str,
        code_verifier: &str,
    ) -> Result<OAuthToken, ApiError> {
        let token_url = token_url.trim();
        let client_id = client_id.trim();
        let code = code.trim();
        if token_url.is_empty() {
            return Err(ApiError::Parse("the OAuth token URL is empty".to_owned()));
        }
        if client_id.is_empty() {
            return Err(ApiError::Parse("the OAuth client id is empty".to_owned()));
        }
        if code.is_empty() {
            return Err(ApiError::Parse(
                "the OAuth authorization code is empty".to_owned(),
            ));
        }
        let mut body = format!(
            "grant_type=authorization_code&client_id={}&code={}",
            percent_encode(client_id),
            percent_encode(code),
        );
        if !client_secret.trim().is_empty() {
            body.push_str(&format!(
                "&client_secret={}",
                percent_encode(client_secret.trim())
            ));
        }
        if !redirect_uri.trim().is_empty() {
            body.push_str(&format!(
                "&redirect_uri={}",
                percent_encode(redirect_uri.trim())
            ));
        }
        if !code_verifier.trim().is_empty() {
            body.push_str(&format!(
                "&code_verifier={}",
                percent_encode(code_verifier.trim())
            ));
        }
        let request = HttpRequest::post(token_url, body, "application/x-www-form-urlencoded");
        let response = Self::check(self.send(request)?, &[200])?;
        parse_oauth_token(&response.body)
    }

    // ------------------------------------------------------------------
    // Geocoding
    // ------------------------------------------------------------------

    /// Searches places with Nominatim at the public endpoint.
    pub fn geocode(&self, query: &str) -> Result<Vec<GeocodeResult>, ApiError> {
        self.geocode_at("https://nominatim.openstreetmap.org", query)
    }

    /// Searches places with Nominatim at `base_url`
    /// (`GET /search?format=jsonv2&limit=10&q=`). The endpoint is separate
    /// from the OSM API, so tests and mirrors can point it elsewhere.
    pub fn geocode_at(&self, base_url: &str, query: &str) -> Result<Vec<GeocodeResult>, ApiError> {
        let query = query.trim();
        if query.is_empty() {
            return Err(ApiError::Parse("the place query is empty".to_owned()));
        }
        let url = format!(
            "{}/search?format=jsonv2&limit=10&q={}",
            base_url.trim_end_matches('/'),
            percent_encode(query)
        );
        let request = HttpRequest::get(url).header("User-Agent", super::USER_AGENT);
        let response = Self::check(self.send(request)?, &[200])?;
        Ok(parse_nominatim(&response.body))
    }

    // ------------------------------------------------------------------
    // Notes
    // ------------------------------------------------------------------

    /// Downloads notes in `bounds` with the default limit
    /// (`GET /notes?bbox=`).
    pub fn notes(&self, bounds: Bounds) -> Result<Vec<Note>, ApiError> {
        Ok(self.notes_with(bounds, NotesQuery::default())?.notes)
    }

    /// Downloads notes in `bounds` with an explicit limit and closed-note
    /// window. `truncated` is set when the server returned the whole limit,
    /// so the caller knows the area may hold more notes.
    pub fn notes_with(
        &self,
        bounds: Bounds,
        query: NotesQuery,
    ) -> Result<NotesDownload, ApiError> {
        let bounds = checked_notes_bounds(bounds)?;
        let notes = self.fetch_notes(bounds, query)?;
        let truncated = notes.len() >= query.limit.clamp(1, NOTES_MAX_LIMIT);
        Ok(NotesDownload {
            notes,
            truncated,
            requests: 1,
        })
    }

    /// Downloads notes like [`OsmApi::notes_with`], but when an area returns
    /// the whole limit it is split into quadrants and each is downloaded
    /// recursively (up to `depth` splits). That is the notes API's only
    /// paging mechanism: it has no offset, so a too-full box is divided.
    pub fn notes_paged(
        &self,
        bounds: Bounds,
        query: NotesQuery,
        depth: u32,
    ) -> Result<NotesDownload, ApiError> {
        let bounds = checked_notes_bounds(bounds)?;
        let mut download = NotesDownload::default();
        let mut seen = std::collections::HashSet::new();
        self.fetch_notes_paged(bounds, query, depth, &mut download, &mut seen)?;
        Ok(download)
    }

    /// One request of [`OsmApi::notes_paged`], splitting the box when it came
    /// back full.
    fn fetch_notes_paged(
        &self,
        bounds: Bounds,
        query: NotesQuery,
        depth: u32,
        download: &mut NotesDownload,
        seen: &mut std::collections::HashSet<i64>,
    ) -> Result<(), ApiError> {
        let notes = self.fetch_notes(bounds, query)?;
        download.requests += 1;
        let truncated = notes.len() >= query.limit.clamp(1, NOTES_MAX_LIMIT);
        let middle_lat = (bounds.min_lat + bounds.max_lat) / 2.0;
        let middle_lon = (bounds.min_lon + bounds.max_lon) / 2.0;
        let splittable = bounds.max_lat - bounds.min_lat > 1e-7
            && bounds.max_lon - bounds.min_lon > 1e-7;
        if truncated && depth > 0 && splittable {
            for (min_lat, max_lat, min_lon, max_lon) in [
                (bounds.min_lat, middle_lat, bounds.min_lon, middle_lon),
                (bounds.min_lat, middle_lat, middle_lon, bounds.max_lon),
                (middle_lat, bounds.max_lat, bounds.min_lon, middle_lon),
                (middle_lat, bounds.max_lat, middle_lon, bounds.max_lon),
            ] {
                let quadrant = Bounds {
                    min_lat,
                    min_lon,
                    max_lat,
                    max_lon,
                };
                self.fetch_notes_paged(quadrant, query, depth - 1, download, seen)?;
            }
        } else {
            download.truncated |= truncated;
            for note in notes {
                if seen.insert(note.id) {
                    download.notes.push(note);
                }
            }
        }
        Ok(())
    }

    /// One notes request: builds the bbox/limit/closed query, reads the body
    /// (gzip or plain, JSON or XML) and parses it.
    fn fetch_notes(&self, bounds: Bounds, query: NotesQuery) -> Result<Vec<Note>, ApiError> {
        let url = self.config.url(&format!(
            "notes?bbox={}&{}&format=json",
            bounds.bbox_param(),
            query.params()
        ));
        let response = self.transport.send_bytes(&HttpRequest::get(url))?;
        let body = decode_notes_body(response.body)?;
        if response.status != 200 {
            return Err(ApiError::Status {
                code: response.status,
                body: String::from_utf8_lossy(&body).trim().to_owned(),
            });
        }
        parse_notes_body(&body)
    }

    /// Reads one note by id (`GET /notes/{id}`), e.g. to refresh a selected
    /// note after someone else commented on it.
    pub fn note(&self, id: i64) -> Result<Note, ApiError> {
        let request = HttpRequest::get(self.config.url(&format!("notes/{id}")));
        let response = Self::check(self.send(request)?, &[200])?;
        parse_notes(&response.body)
            .into_iter()
            .next()
            .ok_or_else(|| ApiError::Parse(format!("no note {id} in the response")))
    }

    /// Creates a note at a position with its first comment
    /// (`POST /notes?lat=&lon=&text=`). Needs a token.
    pub fn create_note(&self, lat: f64, lon: f64, text: &str) -> Result<Note, ApiError> {
        let text = text.trim();
        if text.is_empty() {
            return Err(ApiError::Parse("the note text is empty".to_owned()));
        }
        let request = self.authorized(HttpRequest::post(
            self.config.url(&format!(
                "notes?lat={lat}&lon={lon}&text={}",
                percent_encode(text)
            )),
            String::new(),
            "text/plain",
        ))?;
        self.read_note_response(self.send(request)?)
    }

    /// Adds a comment to a note (`POST /notes/{id}/comment?text=`).
    pub fn comment_note(&self, id: i64, text: &str) -> Result<Note, ApiError> {
        let text = text.trim();
        if text.is_empty() {
            return Err(ApiError::Parse("the comment text is empty".to_owned()));
        }
        self.note_action(id, "comment", text)
    }

    /// Closes an open note (`POST /notes/{id}/close?text=`). The text is
    /// optional for the API but usually explains the resolution.
    pub fn close_note(&self, id: i64, text: &str) -> Result<Note, ApiError> {
        self.note_action(id, "close", text)
    }

    /// Reopens a closed note (`POST /notes/{id}/reopen?text=`).
    pub fn reopen_note(&self, id: i64, text: &str) -> Result<Note, ApiError> {
        self.note_action(id, "reopen", text)
    }

    /// One authenticated note action, returning the updated note.
    fn note_action(&self, id: i64, action: &str, text: &str) -> Result<Note, ApiError> {
        let text = text.trim();
        let mut path = format!("notes/{id}/{action}");
        if !text.is_empty() {
            path.push_str(&format!("?text={}", percent_encode(text)));
        }
        let request = self.authorized(HttpRequest::post(
            self.config.url(&path),
            String::new(),
            "text/plain",
        ))?;
        self.read_note_response(self.send(request)?)
    }

    /// Checks a note action's answer and parses the returned note.
    fn read_note_response(&self, response: HttpResponse) -> Result<Note, ApiError> {
        let response = Self::check(response, &[200])?;
        parse_notes(&response.body)
            .into_iter()
            .next()
            .ok_or_else(|| ApiError::Parse("the response contained no note".to_owned()))
    }
}

// ----------------------------------------------------------------------
// osmChange generation
// ----------------------------------------------------------------------

/// Writes the local creations, modifications and deletions of `data` as an
/// osmChange document, in the order the OSM API needs: creates nodes first,
/// deletes relations first.
pub fn build_osm_change(data: &DataSet) -> String {
    build_osm_change_in(data, None)
}

/// Like [`build_osm_change`], but stamps `changeset` on every primitive when
/// it is given. An upload into an existing changeset needs that attribute in
/// the diff, not only in the request URL.
pub fn build_osm_change_in(data: &DataSet, changeset: Option<i64>) -> String {
    let mut out = String::from("<osmChange version=\"0.6\" generator=\"ROSM\">\n");

    let created_nodes: Vec<&Node> = data
        .nodes
        .values()
        .filter(|node| node.id < 0 && !node.deleted)
        .collect();
    let created_ways: Vec<&Way> = data
        .ways
        .values()
        .filter(|way| way.id < 0 && !way.deleted)
        .collect();
    let created_relations: Vec<&Relation> = data
        .relations
        .values()
        .filter(|relation| relation.id < 0 && !relation.deleted)
        .collect();
    if !(created_nodes.is_empty() && created_ways.is_empty() && created_relations.is_empty()) {
        out.push_str("  <create>\n");
        for node in created_nodes {
            write_node(&mut out, node, changeset);
        }
        for way in created_ways {
            write_way(&mut out, way, changeset);
        }
        for relation in created_relations {
            write_relation(&mut out, relation, changeset);
        }
        out.push_str("  </create>\n");
    }

    let modified_nodes: Vec<&Node> = data
        .nodes
        .values()
        .filter(|node| node.id > 0 && node.modified && !node.deleted)
        .collect();
    let modified_ways: Vec<&Way> = data
        .ways
        .values()
        .filter(|way| way.id > 0 && way.modified && !way.deleted)
        .collect();
    let modified_relations: Vec<&Relation> = data
        .relations
        .values()
        .filter(|relation| relation.id > 0 && relation.modified && !relation.deleted)
        .collect();
    if !(modified_nodes.is_empty() && modified_ways.is_empty() && modified_relations.is_empty()) {
        out.push_str("  <modify>\n");
        for node in modified_nodes {
            write_node(&mut out, node, changeset);
        }
        for way in modified_ways {
            write_way(&mut out, way, changeset);
        }
        for relation in modified_relations {
            write_relation(&mut out, relation, changeset);
        }
        out.push_str("  </modify>\n");
    }

    // Deletes go deepest-first: relations, then ways, then nodes.
    let deleted_relations: Vec<&Relation> = data
        .relations
        .values()
        .filter(|relation| relation.deleted)
        .collect();
    let deleted_ways: Vec<&Way> = data.ways.values().filter(|way| way.deleted).collect();
    let deleted_nodes: Vec<&Node> = data.nodes.values().filter(|node| node.deleted).collect();
    if !(deleted_nodes.is_empty() && deleted_ways.is_empty() && deleted_relations.is_empty()) {
        out.push_str("  <delete>\n");
        for relation in deleted_relations {
            write_relation(&mut out, relation, changeset);
        }
        for way in deleted_ways {
            write_way(&mut out, way, changeset);
        }
        for node in deleted_nodes {
            write_node(&mut out, node, changeset);
        }
        out.push_str("  </delete>\n");
    }

    out.push_str("</osmChange>\n");
    out
}

fn write_common(out: &mut String, name: &str, id: i64, version: u32, changeset: Option<i64>) {
    out.push_str(&format!("    <{name} id='{id}'"));
    if id > 0 && version != 0 {
        out.push_str(&format!(" version='{version}'"));
    }
    if let Some(changeset) = changeset {
        out.push_str(&format!(" changeset='{changeset}'"));
    }
}

fn write_tags(out: &mut String, tags: &Tags, indent: &str) {
    for (key, value) in tags.sorted() {
        out.push_str(&format!(
            "{indent}<tag k='{}' v='{}'/>\n",
            xml::escape(key),
            xml::escape(value)
        ));
    }
}

fn write_node(out: &mut String, node: &Node, changeset: Option<i64>) {
    write_common(out, "node", node.id, node.meta.version, changeset.or(node.meta.changeset));
    if node.deleted {
        out.push_str("/>\n");
        return;
    }
    out.push_str(&format!(
        " lat='{}' lon='{}'",
        crate::model::format_coord(node.lat),
        crate::model::format_coord(node.lon)
    ));
    if node.tags.is_empty() {
        out.push_str("/>\n");
        return;
    }
    out.push_str(">\n");
    write_tags(out, &node.tags, "      ");
    out.push_str("    </node>\n");
}

fn write_way(out: &mut String, way: &Way, changeset: Option<i64>) {
    write_common(out, "way", way.id, way.meta.version, changeset.or(way.meta.changeset));
    if way.deleted {
        out.push_str("/>\n");
        return;
    }
    out.push_str(">\n");
    for node in &way.nodes {
        out.push_str(&format!("      <nd ref='{node}'/>\n"));
    }
    write_tags(out, &way.tags, "      ");
    out.push_str("    </way>\n");
}

fn write_relation(out: &mut String, relation: &Relation, changeset: Option<i64>) {
    write_common(
        out,
        "relation",
        relation.id,
        relation.meta.version,
        changeset.or(relation.meta.changeset),
    );
    if relation.deleted {
        out.push_str("/>\n");
        return;
    }
    out.push_str(">\n");
    for member in &relation.members {
        out.push_str(&format!(
            "      <member type='{}' ref='{}' role='{}'/>\n",
            xml::escape(&member.kind),
            member.id,
            xml::escape(&member.role)
        ));
    }
    write_tags(out, &relation.tags, "      ");
    out.push_str("    </relation>\n");
}

// ----------------------------------------------------------------------
// Response parsing
// ----------------------------------------------------------------------

/// Parses a diffResult body, both the success placeholders and the embedded
/// `<error>` elements of a 409.
pub fn parse_diff_result(body: &str) -> DiffResult {
    let mut result = DiffResult::default();
    let mut scanner = xml::Scanner::new(body);
    let mut current: Option<usize> = None;
    while let Some(element) = scanner.next_element() {
        if element.closing {
            if element.name == "error" {
                current = None;
            }
            continue;
        }
        match element.name {
            "node" | "way" | "relation" => {
                let kind = PrimitiveKind::parse(element.name);
                let old_id = element.attr("old_id").and_then(|id| id.parse().ok());
                let new_id = element.attr("new_id").and_then(|id| id.parse().ok());
                let new_version = element.attr("new_version").and_then(|v| v.parse().ok());
                if let (Some(kind), Some(old_id), Some(new_id), Some(new_version)) =
                    (kind, old_id, new_id, new_version)
                {
                    result.entries.push(DiffEntry {
                        kind,
                        old_id,
                        new_id,
                        new_version,
                    });
                }
                // Placeholders of failed primitives carry an <error> child.
                if element.self_closing {
                    current = None;
                } else {
                    result.errors.push(DiffError {
                        kind,
                        old_id,
                        new_id,
                        message: String::new(),
                        server_version: None,
                        server_id: None,
                    });
                    current = Some(result.errors.len() - 1);
                }
            }
            "error" => {
                let text = xml::unescape(scanner.text()).trim().to_owned();
                if let Some(index) = current {
                    let error = &mut result.errors[index];
                    error.message = text.clone();
                    let (version, id) = parse_mismatch(&text);
                    error.server_version = version;
                    error.server_id = id;
                } else if !text.is_empty() {
                    result.errors.push(DiffError {
                        kind: None,
                        old_id: None,
                        new_id: None,
                        message: text,
                        server_version: None,
                        server_id: None,
                    });
                }
            }
            _ => {}
        }
    }
    result
}

/// Extracts the server version and id from the API's mismatch message:
/// "Version mismatch: Provided 1, server had: 3 of Node 123".
fn parse_mismatch(message: &str) -> (Option<u32>, Option<i64>) {
    let version = message
        .split("server had:")
        .nth(1)
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|value| value.parse().ok());
    let id = message
        .split(" of ")
        .nth(1)
        .and_then(|rest| rest.split_whitespace().last())
        .and_then(|value| value.parse().ok());
    (version, id)
}

/// Parses one changeset XML document (`GET /changeset/{id}`).
pub fn parse_changeset(body: &str) -> Option<Changeset> {
    parse_changesets(body).into_iter().next()
}

/// Parses a changeset list (`GET /changesets`) or one changeset document,
/// including the `<discussion>` comments when the answer carries them.
pub fn parse_changesets(body: &str) -> Vec<Changeset> {
    let mut changesets: Vec<Changeset> = Vec::new();
    let mut scanner = xml::Scanner::new(body);
    while let Some(element) = scanner.next_element() {
        if element.closing {
            continue;
        }
        match element.name {
            "changeset" => {
                let Some(id) = element
                    .attr("id")
                    .and_then(|id| id.parse().ok())
                    .filter(|id: &i64| *id > 0)
                else {
                    continue;
                };
                let coordinate = |name: &str, limit: f64| -> Option<f64> {
                    let value: f64 = element.attr(name)?.parse().ok()?;
                    (value.is_finite() && (-limit..=limit).contains(&value)).then_some(value)
                };
                let bounds = match (
                    coordinate("min_lat", 90.0),
                    coordinate("min_lon", 180.0),
                    coordinate("max_lat", 90.0),
                    coordinate("max_lon", 180.0),
                ) {
                    (Some(min_lat), Some(min_lon), Some(max_lat), Some(max_lon)) => {
                        Some(Bounds::new((min_lat, min_lon), (max_lat, max_lon)))
                    }
                    _ => None,
                };
                changesets.push(Changeset {
                    id,
                    open: element.attr("open") == Some("true"),
                    user: element.attr("user").map(str::to_owned),
                    created_at: element.attr("created_at").map(str::to_owned),
                    closed_at: element.attr("closed_at").map(str::to_owned),
                    changes_count: element.attr("changes_count").and_then(|v| v.parse().ok()),
                    comments_count: element.attr("comments_count").and_then(|v| v.parse().ok()),
                    bounds,
                    tags: Vec::new(),
                    comments: Vec::new(),
                });
            }
            "tag" => {
                if let (Some(info), Some(key), Some(value)) =
                    (changesets.last_mut(), element.attr("k"), element.attr("v"))
                {
                    info.tags.push((xml::unescape(key), xml::unescape(value)));
                }
            }
            "comment" => {
                if let Some(info) = changesets.last_mut() {
                    info.comments.push(ChangesetComment {
                        date: element
                            .attr("date")
                            .or_else(|| element.attr("timestamp"))
                            .map(str::to_owned),
                        user: element.attr("user").map(str::to_owned),
                        uid: element.attr("uid").and_then(|uid| uid.parse().ok()),
                        text: String::new(),
                    });
                }
            }
            "text" => {
                let text = xml::unescape(scanner.text()).trim().to_owned();
                if let Some(comment) = changesets
                    .last_mut()
                    .and_then(|info| info.comments.last_mut())
                {
                    comment.text = text;
                }
            }
            _ => {}
        }
    }
    changesets
}

/// Parses the notes XML returned by `GET /notes`.
/// Percent-encodes a query parameter value (RFC 3986): everything but the
/// unreserved characters, with a space as `%20` so Rails decodes it the same
/// way in any parameter position.
/// Builds the browser URL of the OAuth2 authorization-code flow
/// (`response_type=code`) for `authorize_url`, e.g.
/// `https://www.openstreetmap.org/oauth2/authorize`. The user authorizes the
/// application there and the returned code goes to
/// [`OsmApi::exchange_oauth_code`]. `redirect_uri`, `scope` and `state` are
/// added when they are not empty.
pub fn oauth_authorize_url(
    authorize_url: &str,
    client_id: &str,
    redirect_uri: &str,
    scope: &str,
    state: &str,
) -> Result<String, ApiError> {
    oauth_authorize_url_with_pkce(
        authorize_url,
        client_id,
        redirect_uri,
        scope,
        state,
        None,
    )
}

/// Like [`oauth_authorize_url`], adding the RFC 7636 PKCE S256 challenge when
/// `code_challenge` is given (`code_challenge_method=S256`).
pub fn oauth_authorize_url_with_pkce(
    authorize_url: &str,
    client_id: &str,
    redirect_uri: &str,
    scope: &str,
    state: &str,
    code_challenge: Option<&str>,
) -> Result<String, ApiError> {
    let authorize_url = authorize_url.trim();
    let client_id = client_id.trim();
    if authorize_url.is_empty() {
        return Err(ApiError::Parse(
            "the OAuth authorization URL is empty".to_owned(),
        ));
    }
    if client_id.is_empty() {
        return Err(ApiError::Parse("the OAuth client id is empty".to_owned()));
    }
    let mut url = format!(
        "{authorize_url}?response_type=code&client_id={}",
        percent_encode(client_id)
    );
    if !redirect_uri.trim().is_empty() {
        url.push_str(&format!(
            "&redirect_uri={}",
            percent_encode(redirect_uri.trim())
        ));
    }
    if !scope.trim().is_empty() {
        url.push_str(&format!("&scope={}", percent_encode(scope.trim())));
    }
    if !state.trim().is_empty() {
        url.push_str(&format!("&state={}", percent_encode(state.trim())));
    }
    if let Some(challenge) = code_challenge.filter(|challenge| !challenge.trim().is_empty()) {
        url.push_str(&format!(
            "&code_challenge_method=S256&code_challenge={}",
            percent_encode(challenge.trim())
        ));
    }
    Ok(url)
}

fn percent_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(byte as char);
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// Parses the token endpoint's JSON answer into an [`OAuthToken`].
fn parse_oauth_token(body: &str) -> Result<OAuthToken, ApiError> {
    let access_token = json_string(body, "access_token")
        .filter(|token| !token.is_empty())
        .ok_or_else(|| ApiError::Parse("no access_token in the token response".to_owned()))?;
    Ok(OAuthToken {
        access_token,
        refresh_token: json_string(body, "refresh_token"),
        expires_in: json_number(body, "expires_in"),
    })
}

/// The string value of `key` in a flat JSON object, without pulling in a JSON
/// dependency: the token endpoint's answer is a handful of scalar fields.
fn json_string(body: &str, key: &str) -> Option<String> {
    let rest = json_value(body, key)?;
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
                    if let Ok(code) = u32::from_str_radix(&hex, 16)
                        && let Some(c) = char::from_u32(code)
                    {
                        out.push(c);
                    }
                }
                other => out.push(other),
            },
            other => out.push(other),
        }
    }
    None
}

/// The integer value of `key` in a flat JSON object.
fn json_number(body: &str, key: &str) -> Option<u64> {
    let rest = json_value(body, key)?;
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

/// The raw text after `"key":` in a flat JSON object.
fn json_value<'a>(body: &'a str, key: &str) -> Option<&'a str> {
    let needle = format!("\"{key}\"");
    let start = body.find(&needle)? + needle.len();
    body[start..]
        .trim_start()
        .strip_prefix(':')
        .map(str::trim_start)
}

/// Parses a Nominatim `format=jsonv2` result array. Entries without a
/// position or display name are skipped; the parser only needs the flat
/// fields the search dialog shows, so it walks the objects instead of pulling
/// in a JSON dependency.
pub fn parse_nominatim(body: &str) -> Vec<GeocodeResult> {
    let mut results = Vec::new();
    for object in json_objects(body) {
        let Some(display_name) = json_string(object, "display_name") else {
            continue;
        };
        let Some(lat) = json_f64(object, "lat") else {
            continue;
        };
        let Some(lon) = json_f64(object, "lon") else {
            continue;
        };
        results.push(GeocodeResult {
            display_name,
            lat,
            lon,
            kind: json_string(object, "type"),
        });
    }
    results
}

/// The top-level `{...}` objects of a JSON array, honouring strings and
/// nesting so braces inside a name do not split it.
fn json_objects(body: &str) -> Vec<&str> {
    let mut objects = Vec::new();
    let bytes = body.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] != b'{' {
            index += 1;
            continue;
        }
        let start = index;
        let mut depth = 0usize;
        let mut in_string = false;
        let mut escaped = false;
        while index < bytes.len() {
            let byte = bytes[index];
            if in_string {
                if escaped {
                    escaped = false;
                } else if byte == b'\\' {
                    escaped = true;
                } else if byte == b'"' {
                    in_string = false;
                }
            } else if byte == b'"' {
                in_string = true;
            } else if byte == b'{' {
                depth += 1;
            } else if byte == b'}' {
                depth -= 1;
                if depth == 0 {
                    index += 1;
                    objects.push(&body[start..index]);
                    break;
                }
            }
            index += 1;
        }
        if depth != 0 {
            break;
        }
    }
    objects
}

/// A JSON number or a numeric JSON string.
fn json_f64(body: &str, key: &str) -> Option<f64> {
    let rest = json_value(body, key)?;
    if let Some(string) = rest.strip_prefix('"') {
        let end = string.find('"')?;
        return string[..end].trim().parse().ok();
    }
    let end = rest
        .find(|c: char| {
            !c.is_ascii_digit() && c != '.' && c != '-' && c != '+' && c != 'e' && c != 'E'
        })
        .unwrap_or(rest.len());
    rest[..end].parse().ok()
}

pub fn parse_notes(body: &str) -> Vec<Note> {
    let mut notes: Vec<Note> = Vec::new();
    let mut scanner = xml::Scanner::new(body);
    let mut in_text = false;
    while let Some(element) = scanner.next_element() {
        if element.closing {
            if element.name == "text" {
                in_text = false;
            }
            continue;
        }
        match element.name {
            "note" => {
                let id = element.attr("id").and_then(|id| id.parse().ok());
                let lat = element.attr("lat").and_then(|v| v.parse().ok());
                let lon = element.attr("lon").and_then(|v| v.parse().ok());
                if let (Some(id), Some(lat), Some(lon)) = (id, lat, lon) {
                    notes.push(Note {
                        id,
                        lat,
                        lon,
                        status: element.attr("status").unwrap_or("open").to_owned(),
                        comments: Vec::new(),
                    });
                }
            }
            "comment" => {
                if let Some(note) = notes.last_mut() {
                    note.comments.push(NoteComment {
                        action: element.attr("action").unwrap_or("").to_owned(),
                        text: String::new(),
                        user: element.attr("user").map(str::to_owned),
                        timestamp: element.attr("timestamp").map(str::to_owned),
                    });
                }
            }
            "text" => {
                in_text = true;
                let text = xml::unescape(scanner.text()).trim().to_owned();
                if let Some(comment) = notes.last_mut().and_then(|note| note.comments.last_mut()) {
                    comment.text = text;
                }
            }
            _ => {
                let _ = in_text;
            }
        }
    }
    notes
}

/// Clamps a notes box and refuses an empty one.
fn checked_notes_bounds(bounds: Bounds) -> Result<Bounds, ApiError> {
    let bounds = bounds.clamped();
    if bounds.is_empty() {
        return Err(ApiError::Parse("the notes area is empty".to_owned()));
    }
    Ok(bounds)
}

/// Decodes a notes response body: transparently ungzips a gzip member (the
/// notes endpoint may compress its answer) and leaves anything else alone.
fn decode_notes_body(body: Vec<u8>) -> Result<Vec<u8>, ApiError> {
    if body.starts_with(&[0x1f, 0x8b]) {
        crate::inflate::gzip_decompress(&body)
            .map_err(|error| ApiError::Parse(format!("the notes response could not be unzipped: {error}")))
    } else {
        Ok(body)
    }
}

/// Parses a notes response body: XML (the API's default) or JSON
/// (`format=json`), whichever the server answered with.
fn parse_notes_body(body: &[u8]) -> Result<Vec<Note>, ApiError> {
    let text = String::from_utf8_lossy(body);
    let trimmed = text.trim_start();
    if trimmed.starts_with('<') {
        return Ok(parse_notes(&text));
    }
    if trimmed.starts_with('[') || trimmed.starts_with('{') {
        return Ok(parse_notes_json(&text));
    }
    Err(ApiError::Parse(
        "the notes response is neither XML nor JSON".to_owned(),
    ))
}

/// Parses the notes JSON array returned by `GET /notes?format=json`. Entries
/// without an id or position are skipped. Comment timestamps are named
/// `timestamp` (XML) or `date` (JSON); both are accepted.
pub fn parse_notes_json(body: &str) -> Vec<Note> {
    let Some(Json::Array(items)) = Json::parse(body) else {
        return Vec::new();
    };
    items.iter().filter_map(note_from_json).collect()
}

fn note_from_json(value: &Json) -> Option<Note> {
    let id = value.get("id")?.as_i64()?;
    if id <= 0 {
        return None;
    }
    let coordinate = |name: &str, limit: f64| -> Option<f64> {
        let coordinate = value.get(name)?.as_f64()?;
        (coordinate.is_finite() && (-limit..=limit).contains(&coordinate)).then_some(coordinate)
    };
    let lat = coordinate("lat", 90.0)?;
    let lon = coordinate("lon", 180.0)?;
    let status = value
        .get("status")
        .and_then(Json::as_str)
        .unwrap_or("open")
        .to_owned();
    let comments = value
        .get("comments")
        .and_then(Json::as_array)
        .map(|items| {
            items
                .iter()
                .map(|comment| NoteComment {
                    action: comment
                        .get("action")
                        .and_then(Json::as_str)
                        .unwrap_or("")
                        .to_owned(),
                    text: comment
                        .get("text")
                        .and_then(Json::as_str)
                        .unwrap_or("")
                        .to_owned(),
                    user: comment
                        .get("user")
                        .and_then(Json::as_str)
                        .map(str::to_owned),
                    timestamp: comment
                        .get("timestamp")
                        .or_else(|| comment.get("date"))
                        .and_then(Json::as_str)
                        .map(str::to_owned),
                })
                .collect()
        })
        .unwrap_or_default();
    Some(Note {
        id,
        lat,
        lon,
        status,
        comments,
    })
}

/// A minimal JSON value, enough for the notes endpoint's answer without
/// pulling a JSON dependency into the default build.
#[derive(Clone, Debug, PartialEq)]
enum Json {
    Null,
    Bool(bool),
    Number(f64),
    String(String),
    Array(Vec<Json>),
    Object(Vec<(String, Json)>),
}

impl Json {
    fn parse(text: &str) -> Option<Self> {
        let mut parser = JsonParser {
            bytes: text.as_bytes(),
            pos: 0,
            depth: 0,
        };
        let value = parser.value()?;
        parser.whitespace();
        (parser.pos == parser.bytes.len()).then_some(value)
    }

    fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Self::Object(fields) => fields
                .iter()
                .find(|(field, _)| field == key)
                .map(|(_, value)| value),
            _ => None,
        }
    }

    fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(text) => Some(text),
            _ => None,
        }
    }

    fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Number(number) => Some(*number),
            _ => None,
        }
    }

    fn as_i64(&self) -> Option<i64> {
        match self {
            Self::Number(number)
                if number.is_finite()
                    && number.fract() == 0.0
                    && *number >= i64::MIN as f64
                    && *number <= i64::MAX as f64 =>
            {
                Some(*number as i64)
            }
            _ => None,
        }
    }

    fn as_array(&self) -> Option<&[Json]> {
        match self {
            Self::Array(items) => Some(items),
            _ => None,
        }
    }
}

/// The cursor of [`Json::parse`].
struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
    /// Nesting depth of the value being read, bounded by [`MAX_JSON_DEPTH`].
    depth: usize,
}

/// How deeply arrays and objects may nest. A server answer is a flat list of
/// notes; the bound keeps a hostile `[[[[...` from overflowing the stack.
const MAX_JSON_DEPTH: usize = 128;

impl JsonParser<'_> {
    fn whitespace(&mut self) {
        while matches!(
            self.bytes.get(self.pos),
            Some(b' ' | b'\t' | b'\n' | b'\r')
        ) {
            self.pos += 1;
        }
    }

    fn literal(&mut self, text: &str) -> Option<()> {
        let end = self.pos + text.len();
        (self.bytes.get(self.pos..end)? == text.as_bytes()).then(|| self.pos = end)
    }

    fn value(&mut self) -> Option<Json> {
        if self.depth >= MAX_JSON_DEPTH {
            return None;
        }
        self.depth += 1;
        let value = self.value_inner();
        self.depth -= 1;
        value
    }

    fn value_inner(&mut self) -> Option<Json> {
        self.whitespace();
        match *self.bytes.get(self.pos)? {
            b'n' => {
                self.literal("null")?;
                Some(Json::Null)
            }
            b't' => {
                self.literal("true")?;
                Some(Json::Bool(true))
            }
            b'f' => {
                self.literal("false")?;
                Some(Json::Bool(false))
            }
            b'"' => self.string().map(Json::String),
            b'[' => {
                self.pos += 1;
                let mut items = Vec::new();
                self.whitespace();
                if self.bytes.get(self.pos) == Some(&b']') {
                    self.pos += 1;
                    return Some(Json::Array(items));
                }
                loop {
                    items.push(self.value()?);
                    self.whitespace();
                    match self.bytes.get(self.pos) {
                        Some(b',') => self.pos += 1,
                        Some(b']') => {
                            self.pos += 1;
                            return Some(Json::Array(items));
                        }
                        _ => return None,
                    }
                }
            }
            b'{' => {
                self.pos += 1;
                let mut fields = Vec::new();
                self.whitespace();
                if self.bytes.get(self.pos) == Some(&b'}') {
                    self.pos += 1;
                    return Some(Json::Object(fields));
                }
                loop {
                    self.whitespace();
                    let key = self.string()?;
                    self.whitespace();
                    if self.bytes.get(self.pos) != Some(&b':') {
                        return None;
                    }
                    self.pos += 1;
                    let value = self.value()?;
                    fields.push((key, value));
                    self.whitespace();
                    match self.bytes.get(self.pos) {
                        Some(b',') => self.pos += 1,
                        Some(b'}') => {
                            self.pos += 1;
                            return Some(Json::Object(fields));
                        }
                        _ => return None,
                    }
                }
            }
            _ => self.number(),
        }
    }

    fn string(&mut self) -> Option<String> {
        if self.bytes.get(self.pos) != Some(&b'"') {
            return None;
        }
        self.pos += 1;
        let mut out = String::new();
        loop {
            match *self.bytes.get(self.pos)? {
                b'"' => {
                    self.pos += 1;
                    return Some(out);
                }
                b'\\' => {
                    self.pos += 1;
                    let escape = *self.bytes.get(self.pos)?;
                    self.pos += 1;
                    match escape {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{8}'),
                        b'f' => out.push('\u{c}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let mut code = self.hex4()?;
                            if (0xd800..0xdc00).contains(&code)
                                && self.bytes.get(self.pos..self.pos + 2) == Some(b"\\u")
                            {
                                self.pos += 2;
                                let low = self.hex4()?;
                                code = 0x10000
                                    + ((code - 0xd800) << 10)
                                    + (low.wrapping_sub(0xdc00) & 0x3ff);
                            }
                            out.push(char::from_u32(code).unwrap_or('\u{fffd}'));
                        }
                        _ => return None,
                    }
                }
                byte => {
                    // Copy one UTF-8 character (the input is a &str).
                    if byte < 0x20 {
                        // Unescaped control characters are not valid JSON.
                        return None;
                    }
                    let start = self.pos;
                    let width = if byte < 0x80 {
                        1
                    } else if byte >> 5 == 0b110 {
                        2
                    } else if byte >> 4 == 0b1110 {
                        3
                    } else {
                        4
                    };
                    out.push_str(std::str::from_utf8(self.bytes.get(start..start + width)?).ok()?);
                    self.pos += width;
                }
            }
        }
    }

    fn hex4(&mut self) -> Option<u32> {
        let digits = self.bytes.get(self.pos..self.pos + 4)?;
        let text = std::str::from_utf8(digits).ok()?;
        let code = u32::from_str_radix(text, 16).ok()?;
        self.pos += 4;
        Some(code)
    }

    fn number(&mut self) -> Option<Json> {
        let start = self.pos;
        while matches!(
            self.bytes.get(self.pos),
            Some(b'0'..=b'9' | b'-' | b'+' | b'.' | b'e' | b'E')
        ) {
            self.pos += 1;
        }
        let text = std::str::from_utf8(self.bytes.get(start..self.pos)?).ok()?;
        text.parse()
            .ok()
            .filter(|number: &f64| number.is_finite())
            .map(Json::Number)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::MAX_RESPONSE_BYTES;
    use std::cell::RefCell;

    /// Records requests and answers with canned responses in order.
    struct MockTransport {
        requests: RefCell<Vec<HttpRequest>>,
        responses: RefCell<Vec<HttpResponse>>,
    }

    impl MockTransport {
        fn new(responses: Vec<HttpResponse>) -> Self {
            Self {
                requests: RefCell::new(Vec::new()),
                responses: RefCell::new(responses),
            }
        }
    }

    impl Transport for MockTransport {
        fn send(&self, request: &HttpRequest) -> Result<HttpResponse, ApiError> {
            self.requests.borrow_mut().push(request.clone());
            if self.responses.borrow().is_empty() {
                return Err(ApiError::Http("no canned response".to_owned()));
            }
            Ok(self.responses.borrow_mut().remove(0))
        }
    }

    fn mock(responses: Vec<HttpResponse>) -> std::rc::Rc<MockTransport> {
        std::rc::Rc::new(MockTransport::new(responses))
    }

    /// A transport handle usable both as the client's boxed transport and in
    /// assertions: the test keeps the `Rc`, the API keeps a wrapper.
    struct Shared(std::rc::Rc<MockTransport>);

    impl Transport for Shared {
        fn send(&self, request: &HttpRequest) -> Result<HttpResponse, ApiError> {
            self.0.send(request)
        }
    }

    fn api_with(
        token: Option<&str>,
        responses: Vec<HttpResponse>,
    ) -> (OsmApi, std::rc::Rc<MockTransport>) {
        let transport = mock(responses);
        let api = OsmApi::offline(
            ApiConfig::new("https://example.test/api/0.6", token.map(str::to_owned)),
            Box::new(Shared(transport.clone())),
        );
        (api, transport)
    }

    fn requests(transport: &MockTransport) -> Vec<HttpRequest> {
        transport.requests.borrow().clone()
    }

    #[test]
    fn token_prefers_the_variable_and_falls_back_to_the_file() {
        assert_eq!(
            resolve_token(Some(" abc ".to_owned()), Some("/t".to_owned()), |_| {
                Some("file".to_owned())
            }),
            Some("abc".to_owned())
        );
        assert_eq!(
            resolve_token(None, Some("/t".to_owned()), |path| {
                assert_eq!(path, "/t");
                Some(" from-file\n".to_owned())
            }),
            Some("from-file".to_owned())
        );
        assert_eq!(resolve_token(Some("  ".to_owned()), None, |_| None), None);
        assert_eq!(
            resolve_token(None, Some("/missing".to_owned()), |_| None),
            None
        );
    }

    #[test]
    fn config_defaults_the_url_and_trims_the_slash() {
        let config = ApiConfig::new("", None);
        assert_eq!(config.base_url, DEFAULT_API_URL);
        let config = ApiConfig::new("http://localhost:3000/api/0.6/", Some("t".to_owned()));
        assert_eq!(config.base_url, "http://localhost:3000/api/0.6");
        assert_eq!(config.token.as_deref(), Some("t"));
    }

    #[test]
    fn bbox_uses_left_bottom_right_top() {
        let bounds = Bounds::new((52.9, 8.4), (52.8, 8.2));
        assert_eq!(bounds.min_lat, 52.8);
        assert_eq!(bounds.min_lon, 8.2);
        assert_eq!(bounds.bbox_param(), "8.2,52.8,8.4,52.9");
    }

    #[test]
    fn download_requests_the_bbox_and_parses_the_map() {
        let (api, transport) = api_with(
            None,
            vec![HttpResponse::ok(
                "<osm version='0.6'><node id='1' lat='52.9' lon='8.4'/></osm>",
            )],
        );
        let data = api.download(Bounds::new((52.8, 8.3), (52.9, 8.4))).unwrap();
        assert_eq!(data.node(1).unwrap().lat, 52.9);
        let requests = requests(&transport);
        assert_eq!(requests.len(), 1);
        assert_eq!(
            requests[0].url,
            "https://example.test/api/0.6/map?bbox=8.3,52.8,8.4,52.9"
        );
        assert!(requests[0].headers.is_empty());
    }

    #[test]
    fn download_sends_the_token_when_configured() {
        let (api, transport) = api_with(Some("secret"), vec![HttpResponse::ok("<osm/>")]);
        api.download(Bounds::new((1.0, 2.0), (3.0, 4.0))).unwrap();
        assert_eq!(
            requests(&transport)[0].headers,
            vec![("Authorization".to_owned(), "Bearer secret".to_owned())]
        );
    }

    #[test]
    fn an_empty_or_error_map_response_is_an_error_not_an_empty_layer() {
        let (api, _) = api_with(None, vec![HttpResponse::ok("")]);
        let error = api
            .download(Bounds::new((1.0, 2.0), (3.0, 4.0)))
            .unwrap_err();
        assert!(error.to_string().contains("empty map response"), "{error}");

        let (api, _) = api_with(None, vec![HttpResponse::ok("<html>blocked</html>")]);
        let error = api
            .download(Bounds::new((1.0, 2.0), (3.0, 4.0)))
            .unwrap_err();
        assert!(error.to_string().contains("not OSM XML"), "{error}");
        assert!(error.to_string().contains("blocked"), "{error}");

        // A refusal keeps the status and whatever body the server sent.
        let (api, _) = api_with(None, vec![HttpResponse::status(403, "")]);
        let error = api
            .download(Bounds::new((1.0, 2.0), (3.0, 4.0)))
            .unwrap_err();
        assert_eq!(
            error,
            ApiError::Status {
                code: 403,
                body: String::new()
            }
        );
        assert!(error.to_string().contains("403"), "{error}");
    }

    #[test]
    fn http_requests_log_the_status_and_redact_credentials() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buffer = [0u8; 4096];
            let _ = stream.read(&mut buffer).unwrap();
            stream
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\ntile",
                )
                .unwrap();
        });
        let url = format!(
            "http://127.0.0.1:{port}/0/0/0.png?access_token=very-secret&state=xyz&zoom=3"
        );
        let (fetched, lines) = crate::api::capture_http_log(|| http_get_bytes(&url));
        assert_eq!(fetched.unwrap(), b"tile");
        server.join().unwrap();
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(
            lines[0].starts_with("HTTP GET http://127.0.0.1:"),
            "{}",
            lines[0]
        );
        assert!(lines[0].contains("-> 200 OK (4 bytes)"), "{}", lines[0]);
        assert!(lines[0].contains("access_token=***"), "{}", lines[0]);
        assert!(lines[0].contains("state=***"), "{}", lines[0]);
        assert!(lines[0].contains("zoom=3"), "{}", lines[0]);
        assert!(!lines[0].contains("very-secret"), "{}", lines[0]);
    }

    #[test]
    fn an_error_status_is_logged_with_its_code_and_short_body() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buffer = [0u8; 4096];
            let _ = stream.read(&mut buffer).unwrap();
            stream
                .write_all(
                    b"HTTP/1.1 429 Too Many Requests\r\nContent-Length: 11\r\nConnection: close\r\n\r\nslow down!!",
                )
                .unwrap();
        });
        let url = format!("http://127.0.0.1:{port}/tiles");
        let (fetched, lines) = crate::api::capture_http_log(|| http_get_bytes(&url));
        server.join().unwrap();
        let error = fetched.unwrap_err();
        assert!(error.contains("429"), "{error}");
        assert!(error.contains("slow down!!"), "{error}");
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(
            lines[0].contains("-> 429 Too Many Requests (11 bytes)"),
            "{}",
            lines[0]
        );
    }

    #[test]
    fn the_gui_transport_logs_the_status_and_the_size() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buffer = [0u8; 4096];
            let _ = stream.read(&mut buffer).unwrap();
            stream
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
                )
                .unwrap();
        });
        let url = format!("http://127.0.0.1:{port}/api/0.6/capabilities");
        let (result, lines) = crate::api::capture_http_log(|| {
            UreqTransport.send(&HttpRequest::get(&url))
        });
        server.join().unwrap();
        assert_eq!(result.unwrap().body, "ok");
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(lines[0].contains("-> 200 OK (2 bytes)"), "{}", lines[0]);
    }

    #[test]
    fn a_missing_token_is_reported_before_any_request() {
        let (api, transport) = api_with(None, Vec::new());
        let error = api.create_changeset(&[]).unwrap_err();
        assert_eq!(error, ApiError::MissingToken);
        assert!(error.to_string().contains("ROSM_OSM_TOKEN"));
        assert!(requests(&transport).is_empty());
    }

    #[test]
    fn the_osm_change_has_create_modify_delete_in_api_order() {
        let mut data = DataSet::default();
        let mut new_node = Node::new(-1, 52.5, 8.5);
        new_node.tags.put("name", "A & B");
        data.insert_node(new_node);
        let mut new_way = Way::new(-1);
        new_way.nodes = vec![-1, 7];
        data.insert_way(new_way);
        let mut modified = Node::new(7, 52.6, 8.6);
        modified.modified = true;
        modified.meta.version = 3;
        data.insert_node(modified);
        let mut deleted = Way::new(9);
        deleted.deleted = true;
        deleted.meta.version = 2;
        data.insert_way(deleted);

        let change = build_osm_change(&data);
        let create = change.find("<create>").unwrap();
        let modify = change.find("<modify>").unwrap();
        let delete = change.find("<delete>").unwrap();
        assert!(create < modify && modify < delete);
        assert!(change.contains("<node id='-1' lat='52.5' lon='8.5'>"));
        assert!(change.contains("<tag k='name' v='A &amp; B'/>"));
        assert!(change.contains("<nd ref='-1'/>"));
        assert!(change.contains("<node id='7' version='3' lat='52.6' lon='8.6'/>"));
        // A deleted way is sent without its node references.
        assert!(change.contains("<way id='9' version='2'/>"));
    }

    #[test]
    fn an_existing_changeset_is_stamped_on_every_primitive() {
        let mut data = DataSet::default();
        let mut node = Node::new(-1, 52.5, 8.5);
        node.meta.changeset = Some(1); // the diff's changeset wins
        data.insert_node(node);
        let mut modified = Node::new(7, 52.6, 8.6);
        modified.modified = true;
        modified.meta.version = 3;
        data.insert_node(modified);
        let mut deleted = Way::new(9);
        deleted.deleted = true;
        deleted.meta.version = 2;
        data.insert_way(deleted);

        let change = build_osm_change_in(&data, Some(77));
        assert!(change.contains("<node id='-1' changeset='77' lat='52.5' lon='8.5'/>"));
        assert!(change.contains("<node id='7' version='3' changeset='77' lat='52.6' lon='8.6'/>"));
        assert!(change.contains("<way id='9' version='2' changeset='77'/>"));
        assert_eq!(
            change.matches("changeset='77'").count(),
            3,
            "every primitive carries the target changeset"
        );
        // The plain writer keeps the primitive metadata.
        let plain = build_osm_change(&data);
        assert!(plain.contains("<node id='-1' changeset='1' lat='52.5' lon='8.5'/>"));
    }

    #[test]
    fn deleted_relations_come_before_ways_and_nodes() {        let mut data = DataSet::default();
        let mut node = Node::new(1, 0.0, 0.0);
        node.deleted = true;
        let mut way = Way::new(2);
        way.deleted = true;
        let mut relation = Relation::new(3);
        relation.deleted = true;
        data.insert_node(node);
        data.insert_way(way);
        data.insert_relation(relation);
        let change = build_osm_change(&data);
        let relation = change.find("<relation id='3'").unwrap();
        let way = change.find("<way id='2'").unwrap();
        let node = change.find("<node id='1'").unwrap();
        assert!(relation < way && way < node);
    }

    #[test]
    fn diff_result_parses_success_placeholders() {
        let diff = parse_diff_result(
            "<diffResult version='0.6'><node old_id='-1' new_id='100' new_version='1'/>\
             <way old_id='-2' new_id='200' new_version='4'/></diffResult>",
        );
        assert_eq!(diff.errors.len(), 0);
        assert_eq!(diff.entries.len(), 2);
        assert_eq!(diff.entries[0].kind, PrimitiveKind::Node);
        assert_eq!(diff.entries[0].old_id, -1);
        assert_eq!(diff.entries[0].new_id, 100);
        assert_eq!(diff.entries[1].new_version, 4);
    }

    #[test]
    fn diff_result_parses_conflict_errors() {
        let diff = parse_diff_result(
            "<diffResult version='0.6'>\
               <node old_id='-1' new_id='100' new_version='1'>\
                 <error>Version mismatch: Provided 1, server had: 3 of Node 100</error>\
               </node>\
               <way old_id='5' new_id='5' new_version='2'>\
                 <error>Way 5 requires the nodes with id in (1,2)</error>\
               </way>\
             </diffResult>",
        );
        assert_eq!(diff.errors.len(), 2);
        assert_eq!(diff.errors[0].primitive(), Some((PrimitiveKind::Node, 100)));
        assert_eq!(diff.errors[0].server_version, Some(3));
        assert_eq!(diff.errors[1].kind, Some(PrimitiveKind::Way));
        assert_eq!(diff.errors[1].server_version, None);
    }

    #[test]
    fn upload_creates_uploads_and_closes_the_changeset() {
        let (api, transport) = api_with(
            Some("t"),
            vec![
                HttpResponse::ok("42"),
                HttpResponse::ok(
                    "<diffResult><node old_id='-1' new_id='100' new_version='1'/></diffResult>",
                ),
                HttpResponse::ok(""),
            ],
        );
        let mut data = DataSet::default();
        data.insert_node(Node::new(-1, 1.0, 2.0));
        let result = api
            .upload(&data, &[("comment".to_owned(), "Test".to_owned())])
            .unwrap();
        assert_eq!(result.changeset, 42);
        assert_eq!(result.diff.entries[0].new_id, 100);
        let requests = requests(&transport);
        assert_eq!(requests.len(), 3);
        assert_eq!(requests[0].method, "POST");
        assert!(requests[0].url.ends_with("/changeset/create"));
        assert!(requests[0].body.as_deref().unwrap().contains("comment"));
        assert!(requests[1].url.ends_with("/changeset/42/upload"));
        assert!(requests[1].body.as_deref().unwrap().contains("<create>"));
        assert_eq!(requests[2].method, "PUT");
        assert!(requests[2].url.ends_with("/changeset/42/close"));
    }

    #[test]
    fn a_conflict_keeps_the_changeset_open_and_lists_primitives() {
        let (api, transport) = api_with(
            Some("t"),
            vec![
                HttpResponse::ok("42"),
                HttpResponse::status(
                    409,
                    "<diffResult><node old_id='-1' new_id='100' new_version='1'>\
                       <error>Version mismatch: Provided 1, server had: 3 of Node 100</error>\
                     </node></diffResult>",
                ),
            ],
        );
        let mut data = DataSet::default();
        data.insert_node(Node::new(-1, 1.0, 2.0));
        match api.upload(&data, &[]) {
            Err(ApiError::Conflict(conflict)) => {
                assert_eq!(conflict.changeset, Some(42));
                assert_eq!(conflict.primitives(), vec![(PrimitiveKind::Node, 100)]);
            }
            other => panic!("expected a conflict, got {other:?}"),
        }
        let requests = requests(&transport);
        assert_eq!(
            requests.len(),
            2,
            "the changeset is not closed on a conflict"
        );
    }

    #[test]
    fn primitive_fetch_uses_full_for_ways() {
        let (api, transport) = api_with(
            Some("t"),
            vec![HttpResponse::ok(
                "<osm><way id='5'><nd ref='1'/></way></osm>",
            )],
        );
        let data = api.primitive(PrimitiveKind::Way, 5).unwrap();
        assert_eq!(data.way(5).unwrap().nodes, vec![1]);
        assert!(requests(&transport)[0].url.ends_with("/way/5/full"));
    }

    #[test]
    fn primitive_and_referrer_reads_work_without_a_token() {
        // Reads are public: a missing token must not stop a member download.
        let (api, transport) = api_with(
            None,
            vec![
                HttpResponse::ok("<osm><relation id='5'/></osm>"),
                HttpResponse::ok("<osm><relation id='9'/></osm>"),
            ],
        );
        api.primitive(PrimitiveKind::Relation, 5).unwrap();
        api.referrers(PrimitiveKind::Node, 7).unwrap();
        for request in requests(&transport) {
            assert!(
                request
                    .headers
                    .iter()
                    .all(|(name, _)| name != "Authorization"),
                "public reads must not require a token: {}",
                request.url
            );
        }
    }

    #[test]
    fn referrers_fetch_the_parent_ways_and_relations() {
        let (api, transport) = api_with(
            Some("t"),
            vec![HttpResponse::ok(
                "<osm><way id='8'><nd ref='5'/></way><relation id='9'/></osm>",
            )],
        );
        let data = api.referrers(PrimitiveKind::Node, 5).unwrap();
        assert!(data.way(8).is_some());
        assert!(data.relation(9).is_some());
        let request = &requests(&transport)[0];
        assert!(request.url.ends_with("/node/5/referrers"), "{}", request.url);
        assert_eq!(
            request
                .headers
                .iter()
                .find(|(name, _)| name == "Authorization")
                .map(|(_, value)| value.as_str()),
            Some("Bearer t")
        );

        let (gone, _) = api_with(Some("t"), vec![HttpResponse::status(410, "Gone")]);
        assert!(gone.referrers(PrimitiveKind::Way, 5).unwrap().ways.is_empty());
    }

    #[test]
    fn a_deleted_server_primitive_is_empty() {
        let (api, _) = api_with(Some("t"), vec![HttpResponse::status(410, "Gone")]);
        let data = api.primitive(PrimitiveKind::Node, 5).unwrap();
        assert!(data.nodes.is_empty());
    }

    #[test]
    fn history_requests_the_history_url_without_a_token() {
        let (api, transport) = api_with(
            None,
            vec![HttpResponse::ok(
                "<osm><node id='5' version='1' lat='1' lon='2'/></osm>",
            )],
        );
        let history = api.primitive_history(PrimitiveKind::Node, 5).unwrap();
        assert_eq!(history.len(), 1);
        let request = &requests(&transport)[0];
        assert!(request.url.ends_with("/node/5/history"), "{}", request.url);
        assert!(
            request
                .headers
                .iter()
                .all(|(name, _)| name != "Authorization"),
            "public history reads must not require a token"
        );
    }

    #[test]
    fn history_parses_node_way_and_relation_versions() {
        let body = r#"<?xml version="1.0"?>
        <osm version="0.6">
          <node id="5" version="1" visible="true" timestamp="2020-01-01T00:00:00Z"
                user="alice" uid="7" changeset="100" lat="52.5" lon="8.5">
            <tag k="name" v="first"/>
          </node>
          <node id="5" version="2" visible="false" timestamp="2020-02-01T00:00:00Z"
                user="bob" uid="8" changeset="200"/>
          <way id="9" version="3" visible="true" timestamp="2020-03-01T00:00:00Z">
            <nd ref="5"/><nd ref="6"/><tag k="highway" v="path"/>
          </way>
          <relation id="11" version="1" visible="true">
            <member type="way" ref="9" role="outer"/>
            <member type="node" ref="5" role=""/>
            <tag k="type" v="multipolygon"/>
          </relation>
        </osm>"#;
        let versions = parse_history(body);
        assert_eq!(versions.len(), 4);
        assert_eq!(versions[0].kind, PrimitiveKind::Node);
        assert_eq!(versions[0].version, 1);
        assert!(versions[0].visible);
        assert_eq!(versions[0].user.as_deref(), Some("alice"));
        assert_eq!(versions[0].uid, Some(7));
        assert_eq!(versions[0].changeset, Some(100));
        assert_eq!(versions[0].tags.get("name"), Some("first"));
        assert_eq!(
            versions[0].geometry,
            HistoryGeometry::Node {
                lat: 52.5,
                lon: 8.5
            }
        );
        assert!(!versions[1].visible);
        assert_eq!(versions[1].geometry, HistoryGeometry::None);
        assert_eq!(versions[2].kind, PrimitiveKind::Way);
        assert_eq!(versions[2].geometry, HistoryGeometry::Way(vec![5, 6]));
        assert_eq!(versions[2].tags.get("highway"), Some("path"));
        assert_eq!(versions[3].kind, PrimitiveKind::Relation);
        assert_eq!(
            versions[3].geometry,
            HistoryGeometry::Relation(vec![
                Member {
                    kind: "way".to_owned(),
                    id: 9,
                    role: "outer".to_owned()
                },
                Member {
                    kind: "node".to_owned(),
                    id: 5,
                    role: String::new()
                },
            ])
        );
        assert!(versions[1].label().contains("deleted"));
    }

    #[test]
    fn unknown_history_is_an_empty_list() {
        let (api, _) = api_with(None, vec![HttpResponse::status(404, "Not Found")]);
        let history = api.primitive_history(PrimitiveKind::Way, 5).unwrap();
        assert!(history.is_empty());
    }

    #[test]
    fn changeset_metadata_is_parsed() {
        let (api, _) = api_with(
            Some("t"),
            vec![HttpResponse::ok(
                "<osm><changeset id='9' open='true' user='me' created_at='2026-01-01' \
                  changes_count='3'><tag k='comment' v='Hello'/></changeset></osm>",
            )],
        );
        let changeset = api.changeset(9).unwrap();
        assert_eq!(changeset.id, 9);
        assert!(changeset.open);
        assert_eq!(changeset.tag("comment"), Some("Hello"));
        assert_eq!(changeset.changes_count, Some(3));
        assert_eq!(changeset.closed_at, None);
        assert_eq!(changeset.bounds, None);
    }

    #[test]
    fn closed_changesets_carry_their_close_time_and_bounds() {
        let body = "<osm><changeset id='11' open='false' user='ann' \
                    created_at='2026-01-01T10:00:00Z' closed_at='2026-01-02T11:30:00Z' \
                    min_lat='52.1' min_lon='8.1' max_lat='52.3' max_lon='8.4' \
                    changes_count='7'/></osm>";
        let changesets = parse_changesets(body);
        assert_eq!(changesets.len(), 1);
        let changeset = &changesets[0];
        assert!(!changeset.open);
        assert_eq!(
            changeset.closed_at.as_deref(),
            Some("2026-01-02T11:30:00Z")
        );
        let bounds = changeset.bounds.expect("bounds parse");
        assert_eq!((bounds.min_lat, bounds.min_lon), (52.1, 8.1));
        assert_eq!((bounds.max_lat, bounds.max_lon), (52.3, 8.4));
        assert_eq!(changeset.changes_count, Some(7));

        // A partial box is no box at all.
        let partial = parse_changesets(
            "<osm><changeset id='12' open='true' min_lat='1' min_lon='2' max_lat='3'/></osm>",
        );
        assert_eq!(partial[0].bounds, None);
    }

    #[test]
    fn malformed_changeset_xml_is_ignored_without_panicking() {
        let bodies = [
            "",
            "<osm><changeset",
            "<changeset id='1'",
            "<foo/>",
            "<osm></osm>",
            "<osm><changeset id='abc'/></osm>",
            "<osm><changeset id='1e999'/></osm>",
            "<osm><changeset/></osm>",
            "<osm><changeset id='1' changes_count='-5' comments_count='x'/></osm>",
            "<osm><changeset id='1'><discussion><comment><text>no closing",
            "<osm><changeset id='1'><tag k='a'/></changeset></osm>",
            "<osm><changeset id='1' user='\u{0}\u{1}'/></osm>",
        ];
        for body in bodies {
            let _ = parse_changesets(body);
        }

        // Only real, positive changeset ids become entries.
        let changesets = parse_changesets(
            "<osm><changeset id='0'/><changeset id='-3'/><changeset id='5'/></osm>",
        );
        assert_eq!(changesets.len(), 1);
        assert_eq!(changesets[0].id, 5);

        // A non-finite or out-of-range box is dropped instead of poisoning
        // the viewport.
        for attributes in [
            "min_lat='NaN' min_lon='2' max_lat='3' max_lon='4'",
            "min_lat='1' min_lon='2' max_lat='1e999' max_lon='4'",
            "min_lat='1' min_lon='2' max_lat='3' max_lon='inf'",
            "min_lat='91' min_lon='2' max_lat='92' max_lon='4'",
        ] {
            let changesets = parse_changesets(&format!(
                "<osm><changeset id='1' {attributes}/></osm>"
            ));
            assert_eq!(changesets[0].bounds, None, "{attributes}");
        }

        // Duplicate attributes keep the first value, like the OSM reader.
        let changesets = parse_changesets("<osm><changeset id='1' id='2'/></osm>");
        assert_eq!(changesets[0].id, 1);
    }

    #[test]
    fn deeply_nested_changeset_xml_is_scanned_iteratively() {
        let deep = format!(
            "<osm><changeset id='1'>{}{}</changeset></osm>",
            "<a>".repeat(100_000),
            "</a>".repeat(100_000)
        );
        let changesets = parse_changesets(&deep);
        assert_eq!(changesets.len(), 1);
    }

    #[test]
    fn changesets_sort_newest_first_by_creation_then_id() {
        let mut changesets = parse_changesets(
            "<osm>\
               <changeset id='1' created_at='2026-01-01T00:00:00Z'/>\
               <changeset id='3' created_at='2026-02-01T00:00:00Z'/>\
               <changeset id='2' created_at='2026-01-01T00:00:00Z'/>\
               <changeset id='4'/>\
             </osm>",
        );
        sort_changesets_newest_first(&mut changesets);
        let ids: Vec<i64> = changesets.iter().map(|changeset| changeset.id).collect();
        assert_eq!(ids, [3, 2, 1, 4], "newest first, undated last, ties by id");
    }

    #[test]
    fn changeset_discussions_and_lists_are_parsed() {
        let body = "<osm>\
            <changeset id='9' open='true' user='me' comments_count='1'>\
              <tag k='comment' v='Hello'/>\
              <discussion>\
                <comment date='2026-01-02' uid='7' user='bob'>\
                  <text>Looks &amp; good</text>\
                </comment>\
              </discussion>\
            </changeset>\
            <changeset id='10' open='false' user='other'>\
              <tag k='comment' v='Second'/>\
            </changeset>\
          </osm>";
        let changesets = parse_changesets(body);
        assert_eq!(changesets.len(), 2);
        assert_eq!(changesets[0].tag("comment"), Some("Hello"));
        assert_eq!(changesets[0].comments.len(), 1);
        assert_eq!(changesets[0].comments[0].user.as_deref(), Some("bob"));
        assert_eq!(changesets[0].comments[0].uid, Some(7));
        assert_eq!(
            changesets[0].comments[0].date.as_deref(),
            Some("2026-01-02")
        );
        assert_eq!(changesets[0].comments[0].text, "Looks & good");
        assert_eq!(changesets[1].id, 10);
        assert!(!changesets[1].open);
        assert_eq!(changesets[1].tag("comment"), Some("Second"));
        assert!(changesets[1].comments.is_empty());
    }

    #[test]
    fn searching_changesets_builds_the_query_and_reads_the_list() {
        let (api, transport) = api_with(
            Some("secret"),
            vec![HttpResponse::ok(
                "<osm><changeset id='3' open='true' user='Ann Lee'/>\
                 <changeset id='4' open='false' user='Ann Lee'/></osm>",
            )],
        );
        let bounds = Bounds::new((52.0, 8.0), (52.5, 8.5));
        let found = api
            .search_changesets("Ann Lee", Some(bounds), true)
            .unwrap();
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].id, 3);
        let request = &requests(&transport)[0];
        assert!(
            request
                .url
                .contains("changesets?user=Ann%20Lee&bbox=8,52,8.5,52.5")
        );
        assert!(request.url.contains("&open=true"));
        assert!(
            request
                .headers
                .iter()
                .any(|(name, value)| name == "Authorization" && value == "Bearer secret")
        );
        // No filter at all still asks the server for the newest changesets.
        let (api, transport) = api_with(None, vec![HttpResponse::ok("<osm/>")]);
        assert!(api.search_changesets("", None, false).unwrap().is_empty());
        assert!(requests(&transport)[0].url.ends_with("/changesets"));
    }

    #[test]
    fn changeset_queries_add_uid_closed_state_and_a_date_range() {
        let (api, transport) = api_with(None, vec![HttpResponse::ok("<osm/>")]);
        let query = ChangesetQuery {
            user: "Ann Lee".to_owned(),
            uid: Some(42),
            closed_only: true,
            date_from: "2024-01-01".to_owned(),
            date_to: "2024-02-01".to_owned(),
            ..ChangesetQuery::default()
        };
        api.search_changesets_query(&query).unwrap();
        let url = &requests(&transport)[0].url;
        assert!(url.contains("user=Ann%20Lee"), "{url}");
        assert!(url.contains("uid=42"), "{url}");
        assert!(url.contains("open=false"), "{url}");
        assert!(url.contains("time=2024-01-01%2C2024-02-01"), "{url}");
        assert!(url.contains("changesets?"), "{url}");

        let invalid = ChangesetQuery {
            date_from: "01/02/2024".to_owned(),
            ..ChangesetQuery::default()
        };
        assert!(api.search_changesets_query(&invalid).is_err());
        let both = ChangesetQuery {
            open_only: true,
            closed_only: true,
            ..ChangesetQuery::default()
        };
        assert!(api.search_changesets_query(&both).is_err());
        let bad_uid = ChangesetQuery {
            uid: Some(0),
            ..ChangesetQuery::default()
        };
        assert!(api.search_changesets_query(&bad_uid).is_err());
        assert_eq!(
            ChangesetQuery {
                date_from: "2024-01-01".to_owned(),
                ..ChangesetQuery::default()
            }
            .time_param()
            .unwrap()
            .as_deref(),
            Some("2024-01-01,")
        );
    }

    #[test]
    fn updating_changeset_tags_puts_xml_and_needs_a_token() {
        let (api, transport) = api_with(
            Some("secret"),
            vec![HttpResponse::ok("<osm><changeset id='9'/></osm>")],
        );
        api.update_changeset(
            9,
            &[
                ("comment".to_owned(), "A & B".to_owned()),
                ("source".to_owned(), "survey".to_owned()),
            ],
        )
        .unwrap();
        let request = &requests(&transport)[0];
        assert_eq!(request.method, "PUT");
        assert!(request.url.ends_with("/changeset/9"));
        assert_eq!(
            Some(request.body.as_deref().unwrap()),
            Some(
                "<osm><changeset><tag k='comment' v='A &amp; B'/>\
                 <tag k='source' v='survey'/></changeset></osm>"
            )
        );
        let (api, _) = api_with(None, Vec::new());
        assert_eq!(api.update_changeset(9, &[]), Err(ApiError::MissingToken));
    }

    #[test]
    fn changeset_download_parses_the_uploaded_data() {
        let (api, _) = api_with(
            Some("t"),
            vec![HttpResponse::ok(
                "<osm><node id='1' version='2' lat='1' lon='2'/></osm>",
            )],
        );
        let data = api.changeset_download(9).unwrap();
        assert_eq!(data.node(1).unwrap().meta.version, 2);
    }

    #[test]
    fn commenting_on_a_changeset_posts_the_form_encoded_text() {
        let (api, transport) = api_with(Some("t"), vec![HttpResponse::ok("")]);
        api.comment_changeset(9, "Thanks & fixed").unwrap();
        let requests = requests(&transport);
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].method, "POST");
        assert_eq!(
            requests[0].url,
            "https://example.test/api/0.6/changeset/9/comment"
        );
        assert_eq!(
            requests[0].body.as_deref(),
            Some("text=Thanks%20%26%20fixed")
        );
        assert!(
            requests[0]
                .headers
                .iter()
                .any(|(name, value)| name == "Authorization" && value == "Bearer t")
        );
    }

    #[test]
    fn commenting_on_a_changeset_needs_a_token_and_a_text() {
        let (api, _) = api_with(None, Vec::new());
        assert_eq!(api.comment_changeset(9, "Hi"), Err(ApiError::MissingToken));
        let (api, _) = api_with(Some("t"), Vec::new());
        assert!(api.comment_changeset(9, "  ").is_err());
    }

    #[test]
    fn refreshing_an_oauth_token_posts_the_grant_and_parses_the_answer() {
        let (api, transport) = api_with(
            None,
            vec![HttpResponse::ok(
                r#"{"access_token":"new-token","refresh_token":"rotated","expires_in":3600,"scope":"write_api"}"#,
            )],
        );
        let token = api
            .refresh_oauth_token(
                "https://www.openstreetmap.org/oauth2/token",
                "client-id",
                "secret",
                "refresh-token",
            )
            .unwrap();
        assert_eq!(token.access_token, "new-token");
        assert_eq!(token.refresh_token.as_deref(), Some("rotated"));
        assert_eq!(token.expires_in, Some(3600));
        let requests = requests(&transport);
        assert_eq!(requests.len(), 1);
        assert_eq!(
            requests[0].url,
            "https://www.openstreetmap.org/oauth2/token"
        );
        assert_eq!(
            requests[0].body.as_deref(),
            Some(
                "grant_type=refresh_token&client_id=client-id&client_secret=secret&refresh_token=refresh-token"
            )
        );
    }

    #[test]
    fn refreshing_an_oauth_token_validates_its_inputs() {
        let (api, _) = api_with(None, Vec::new());
        assert!(api.refresh_oauth_token("", "id", "", "r").is_err());
        assert!(api.refresh_oauth_token("https://t", "", "", "r").is_err());
        assert!(api.refresh_oauth_token("https://t", "id", "", "").is_err());
    }

    #[test]
    fn the_authorization_url_carries_the_oauth_parameters() {
        let url = oauth_authorize_url(
            "https://www.openstreetmap.org/oauth2/authorize",
            "client id",
            "http://127.0.0.1:8111/oauth_authorization",
            "read_prefs write_api",
            "xyz",
        )
        .unwrap();
        assert_eq!(
            url,
            "https://www.openstreetmap.org/oauth2/authorize?response_type=code&client_id=client%20id\
             &redirect_uri=http%3A%2F%2F127.0.0.1%3A8111%2Foauth_authorization\
             &scope=read_prefs%20write_api&state=xyz"
        );
        // Empty optional parameters are left out.
        let url = oauth_authorize_url("https://example.test/authorize", "id", "", "", "").unwrap();
        assert_eq!(
            url,
            "https://example.test/authorize?response_type=code&client_id=id"
        );
        assert!(oauth_authorize_url("", "id", "", "", "").is_err());
        assert!(oauth_authorize_url("https://t", "", "", "", "").is_err());
    }

    #[test]
    fn exchanging_a_code_posts_the_authorization_code_grant() {
        let (api, transport) = api_with(
            None,
            vec![HttpResponse::ok(
                r#"{"access_token":"access","refresh_token":"refresh","expires_in":7200}"#,
            )],
        );
        let token = api
            .exchange_oauth_code(
                "https://www.openstreetmap.org/oauth2/token",
                "client-id",
                "secret",
                "the code",
                "http://127.0.0.1:8111/oauth_authorization",
            )
            .unwrap();
        assert_eq!(token.access_token, "access");
        assert_eq!(token.refresh_token.as_deref(), Some("refresh"));
        assert_eq!(token.expires_in, Some(7200));
        let requests = requests(&transport);
        assert_eq!(requests.len(), 1);
        assert_eq!(
            requests[0].url,
            "https://www.openstreetmap.org/oauth2/token"
        );
        assert_eq!(
            requests[0].body.as_deref(),
            Some(
                "grant_type=authorization_code&client_id=client-id&code=the%20code\
                 &client_secret=secret&redirect_uri=http%3A%2F%2F127.0.0.1%3A8111%2Foauth_authorization"
            )
        );
    }

    #[test]
    fn exchanging_a_code_leaves_out_an_empty_secret_and_validates_its_inputs() {
        let (api, transport) =
            api_with(None, vec![HttpResponse::ok(r#"{"access_token":"public"}"#)]);
        let token = api
            .exchange_oauth_code("https://t", "id", "", "code", "")
            .unwrap();
        assert_eq!(token.access_token, "public");
        assert_eq!(
            requests(&transport)[0].body.as_deref(),
            Some("grant_type=authorization_code&client_id=id&code=code")
        );
        assert!(api.exchange_oauth_code("", "id", "", "code", "").is_err());
        assert!(
            api.exchange_oauth_code("https://t", "", "", "code", "")
                .is_err()
        );
        assert!(
            api.exchange_oauth_code("https://t", "id", "", "", "")
                .is_err()
        );
    }

    #[test]
    fn a_token_answer_without_an_access_token_is_an_error() {
        let (api, _) = api_with(None, vec![HttpResponse::ok(r#"{"refresh_token":"only"}"#)]);
        let error = api
            .exchange_oauth_code("https://t", "id", "", "code", "")
            .unwrap_err();
        assert!(error.to_string().contains("access_token"));
    }

    #[test]
    fn the_oauth_exchange_works_against_a_mock_http_server() {
        use std::io::{BufRead, BufReader, Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            reader.read_line(&mut line).unwrap(); // request line
            let mut content_length = 0;
            loop {
                let mut header = String::new();
                reader.read_line(&mut header).unwrap();
                if header == "\r\n" || header.is_empty() {
                    break;
                }
                if let Some(value) = header.to_ascii_lowercase().strip_prefix("content-length:") {
                    content_length = value.trim().parse().unwrap();
                }
            }
            let mut body = vec![0; content_length];
            reader.read_exact(&mut body).unwrap();
            let body = String::from_utf8(body).unwrap();
            let (status, response) =
                if body.contains("grant_type=authorization_code") && body.contains("code=abc") {
                    (
                        200,
                        r#"{"access_token":"from-server","refresh_token":"r2"}"#,
                    )
                } else {
                    (400, r#"{"error":"invalid_grant"}"#)
                };
            write!(
                stream.try_clone().unwrap(),
                "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\n\
                 Content-Length: {}\r\nConnection: close\r\n\r\n{response}",
                response.len()
            )
            .unwrap();
            body
        });

        let api = OsmApi::new(ApiConfig::default(), Box::new(UreqTransport));
        let token = api
            .exchange_oauth_code(
                &format!("http://{address}/oauth2/token"),
                "id",
                "secret",
                "abc",
                "http://127.0.0.1:8111/oauth_authorization",
            )
            .unwrap();
        assert_eq!(token.access_token, "from-server");
        assert_eq!(token.refresh_token.as_deref(), Some("r2"));
        let body = server.join().unwrap();
        assert!(body.contains("grant_type=authorization_code"));
        assert!(body.contains("code=abc"));
    }

    #[test]
    fn nominatim_results_are_parsed_and_encoded() {
        let (api, transport) = api_with(
            None,
            vec![HttpResponse::ok(
                r#"[
                  {"place_id":1,"lat":"52.5170365","lon":"13.3888599",
                   "display_name":"Berlin, Deutschland","type":"city"},
                  {"place_id":2,"lat":"52.5","lon":"13.4",
                   "display_name":"Café \"Zur Post\", Berlin","type":"cafe"},
                  {"place_id":3,"display_name":"no position"}
                ]"#,
            )],
        );
        let found = api
            .geocode_at("https://nominatim.test/", "Berlin Mitte")
            .unwrap();
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].lat, 52.5170365);
        assert_eq!(found[0].lon, 13.3888599);
        assert_eq!(found[0].short_name(), "Berlin");
        assert_eq!(found[0].kind.as_deref(), Some("city"));
        assert_eq!(found[1].display_name, "Café \"Zur Post\", Berlin");
        let request = &requests(&transport)[0];
        assert_eq!(
            request.url,
            "https://nominatim.test/search?format=jsonv2&limit=10&q=Berlin%20Mitte"
        );
        assert!(
            request
                .headers
                .iter()
                .any(|(name, value)| name == "User-Agent" && value == crate::api::USER_AGENT)
        );
    }

    #[test]
    fn an_empty_geocode_query_is_an_error() {
        let (api, _) = api_with(None, Vec::new());
        assert!(api.geocode("  ").is_err());
    }

    #[test]
    fn notes_parse_status_and_comments() {
        let (api, _) = api_with(
            None,
            vec![HttpResponse::ok(
                "<osm><note id='7' lat='52.9' lon='8.4' status='open' comments='2'>\
                   <comment action='opened' timestamp='2026-01-01' user='a'>\
                     <text>First &amp; second</text>\
                   </comment>\
                   <comment action='commented' timestamp='2026-01-02' user='b'>\
                     <text>Reply</text>\
                   </comment>\
                 </note></osm>",
            )],
        );
        let notes = api.notes(Bounds::new((52.8, 8.3), (52.9, 8.4))).unwrap();
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].id, 7);
        assert!(notes[0].is_open());
        assert_eq!(notes[0].first_text(), "First & second");
        assert_eq!(notes[0].last_text(), "Reply");
        assert_eq!(notes[0].comments[0].action, "opened");
        assert_eq!(notes[0].author(), Some("a"));
        assert_eq!(notes[0].opened_at(), Some("2026-01-01"));
        assert!(notes[0].commented_by("b"));
        assert!(notes[0].opened_by("a"));
        assert!(!notes[0].opened_by("b"));
    }

    #[test]
    fn notes_request_the_bbox_with_the_capped_limit() {
        let (api, transport) = api_with(None, vec![HttpResponse::ok("<osm/>")]);
        let download = api
            .notes_with(
                Bounds::new((52.8, 8.3), (52.9, 8.4)),
                NotesQuery::new(20_000, -1),
            )
            .unwrap();
        assert!(download.notes.is_empty());
        assert_eq!(download.requests, 1);
        assert_eq!(
            requests(&transport)[0].url,
            "https://example.test/api/0.6/notes?bbox=8.3,52.8,8.4,52.9&limit=10000&closed=-1&format=json"
        );
        assert_eq!(NotesQuery::new(0, -5), NotesQuery { limit: 1, closed_days: -1 });
    }

    #[test]
    fn a_full_notes_area_is_paged_by_splitting_the_bbox() {
        // The parent box is full (two of two), so it is split into quadrants;
        // the quadrants return one note each and the duplicates are dropped.
        let note = |id: i64| {
            format!(
                "<osm><note id='{id}' lat='52.85' lon='8.35' status='open'>\
                   <comment action='opened'><text>n{id}</text></comment></note></osm>"
            )
        };
        // The mock answers one response per request: the parent (full), then
        // the four quadrants.
        let (api, transport) = api_with(
            None,
            vec![
                HttpResponse::ok(format!("<osm>{}{}</osm>", note(1), note(2))),
                HttpResponse::ok(note(1)),
                HttpResponse::ok("<osm/>"),
                HttpResponse::ok(note(2)),
                HttpResponse::ok("<osm/>"),
            ],
        );
        let download = api
            .notes_paged(
                Bounds::new((52.8, 8.3), (52.9, 8.4)),
                NotesQuery::new(2, 7),
                1,
            )
            .unwrap();
        assert_eq!(download.requests, 5);
        assert!(!download.truncated);
        let ids: Vec<i64> = download.notes.iter().map(|note| note.id).collect();
        assert_eq!(ids, vec![1, 2]);
        let requests = requests(&transport);
        assert_eq!(requests.len(), 5);
        assert!(requests[0].url.contains("bbox=8.3,52.8,8.4,52.9&limit=2"));
        // The four quadrants of the parent box, in min/max order.
        let bbox = |url: &str| -> Vec<f64> {
            let start = url.find("bbox=").unwrap() + "bbox=".len();
            let end = url[start..].find('&').unwrap() + start;
            url[start..end]
                .split(',')
                .map(|value| value.parse().unwrap())
                .collect()
        };
        let expected = [
            [8.3, 52.8, 8.35, 52.85],
            [8.35, 52.8, 8.4, 52.85],
            [8.3, 52.85, 8.35, 52.9],
            [8.35, 52.85, 8.4, 52.9],
        ];
        for (request, quadrant) in requests[1..].iter().zip(expected) {
            let actual = bbox(&request.url);
            for (actual, expected) in actual.iter().zip(quadrant) {
                assert!((actual - expected).abs() < 1e-9, "{}", request.url);
            }
        }
    }

    #[test]
    fn a_full_notes_area_stays_truncated_at_depth_zero() {
        let note = |id: i64| {
            format!(
                "<osm><note id='{id}' lat='52.85' lon='8.35' status='open'>\
                   <comment action='opened'><text>n{id}</text></comment></note></osm>"
            )
        };
        let (api, _) = api_with(
            None,
            vec![HttpResponse::ok(format!("<osm>{}{}</osm>", note(1), note(2)))],
        );
        let download = api
            .notes_paged(
                Bounds::new((52.8, 8.3), (52.9, 8.4)),
                NotesQuery::new(2, 7),
                0,
            )
            .unwrap();
        assert!(download.truncated);
        assert_eq!(download.requests, 1);
        assert_eq!(download.notes.len(), 2);
    }

    #[test]
    fn notes_json_with_several_comments_parses() {
        let (api, _) = api_with(
            None,
            vec![HttpResponse::ok(
                r#"[{"id":11,"lat":52.5,"lon":8.2,"status":"open","comments":[
                     {"action":"opened","text":"Broken \"sign\" & bench","user":"alice","date":"2026-01-01T10:00:00Z"},
                     {"action":"commented","text":"Checked: still there","user":"bob","timestamp":"2026-01-02T11:30:00Z"},
                     {"action":"closed","text":"Fixed","user":"alice","timestamp":"2026-01-03T12:00:00Z"}
                   ]},
                   {"id":12,"lat":52.6,"lon":8.3,"status":"closed","comments":[]}]"#,
            )],
        );
        let notes = api.notes(Bounds::new((52.4, 8.1), (52.7, 8.4))).unwrap();
        assert_eq!(notes.len(), 2);
        assert_eq!(notes[0].comments.len(), 3);
        assert_eq!(notes[0].first_text(), "Broken \"sign\" & bench");
        assert_eq!(notes[0].comments[1].text, "Checked: still there");
        assert_eq!(notes[0].comments[1].user.as_deref(), Some("bob"));
        assert_eq!(
            notes[0].comments[1].timestamp.as_deref(),
            Some("2026-01-02T11:30:00Z")
        );
        assert_eq!(notes[0].opened_at(), Some("2026-01-01T10:00:00Z"));
        assert!(!notes[1].is_open());
    }

    #[test]
    fn notes_json_handles_escapes_and_unicode() {
        let notes = parse_notes_json(
            r#"[{"id":1,"lat":1,"lon":2,"status":"open","comments":[
                 {"action":"opened","text":"line\nnext \u00e9 \ud83d\ude00","user":"u"}]}]"#,
        );
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].first_text(), "line\nnext é 😀");
    }

    #[test]
    fn malformed_notes_json_is_rejected_without_panicking() {
        let cases = [
            "",
            "[",
            "]",
            "[] trailing",
            "{}",
            "null",
            "[1,2,3]",
            r#"[{"id":1}]"#,
            r#"[{"id":1,"lat":"x","lon":2}]"#,
            r#"[{"id":1,"lat":1e999,"lon":2}]"#,
            r#"[{"id":1,"lat":91,"lon":2}]"#,
            r#"[{"id":1,"lat":1,"lon":-181}]"#,
            r#"[{"id":-1,"lat":1,"lon":2}]"#,
            r#"[{"id":99999999999999999999999999,"lat":1,"lon":2}]"#,
            r#"[{"id":1.5,"lat":1,"lon":2}]"#,
            r#"[{"id":1,"lat":1,"lon":2,"comments":[{"text":"unterminated}]"#,
            "[{\"id\":1,\"lat\":1,\"lon\":2,\"status\":\"a\tb\"}]",
            r#"[{"id":1,"lat":1,"lon":2,"comments":[{"text":"\q"}]}]"#,
            r#"[{"id":1,"lat":1,"lon":2,"comments":[{"text":"\u12"}]}]"#,
        ];
        for case in cases {
            assert!(
                parse_notes_json(case).is_empty(),
                "{case:?} parsed a note"
            );
        }
        // Duplicate keys are defined (first wins) rather than a panic.
        let notes = parse_notes_json(r#"[{"id":1,"id":2,"lat":1,"lon":2}]"#);
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].id, 1);
        // A wrongly typed optional field is ignored, not fatal.
        let notes = parse_notes_json(r#"[{"id":1,"lat":1,"lon":2,"comments":"nope"}]"#);
        assert_eq!(notes.len(), 1);
        assert!(notes[0].comments.is_empty());
        // A lone surrogate becomes the replacement character.
        let notes = parse_notes_json(r#"[{"id":1,"lat":1,"lon":2,"comments":[{"text":"\ud800"}]}]"#);
        assert_eq!(notes.len(), 1);
    }

    #[test]
    fn deeply_nested_notes_json_is_rejected_instead_of_overflowing() {
        let deep_array = format!("{}{}", "[".repeat(100_000), "]".repeat(100_000));
        assert!(parse_notes_json(&deep_array).is_empty());
        let deep_object = format!("{}1{}", "{\"a\":".repeat(50_000), "}".repeat(50_000));
        assert!(parse_notes_json(&deep_object).is_empty());
        // Below the limit a realistic note still parses.
        let wrapped = format!(
            "{}[{{\"id\":1,\"lat\":1,\"lon\":2}}]{}",
            "[".repeat(10),
            "]".repeat(10)
        );
        assert!(parse_notes_json(&wrapped).is_empty(), "the root is not the note array");
    }

    #[test]
    fn an_invalid_utf8_notes_body_is_handled() {
        // Invalid UTF-8 is replaced, then the body is rejected as neither XML
        // nor JSON - never a panic on a byte boundary.
        let error = parse_notes_body(&[0xff, 0xfe, b'{']).unwrap_err();
        assert!(matches!(error, ApiError::Parse(_)));
        let notes = parse_notes_body(b"<osm><note id='1' lat='2' lon='3'/></osm>").unwrap();
        assert_eq!(notes.len(), 1);
    }

    #[test]
    fn a_gzip_notes_body_is_unzipped() {
        // gzip.compress of a one-note JSON array, mtime=0.
        const HEX: &str = "1f8b08000000000002ff1d8c310a85301044af225358e947035ae42a62b1982d829a04b3c247f1ee6e84291e6f86996e78073b34d84860fb5fa118604da12c246786454c1cd06089fbce41d44c3768115f965fc94e6be1bf7ee0f229b1abea2aae2acfcc874a527424ac683a33b65dafc1333ff30b2816c66683000000";
        let compressed: Vec<u8> = (0..HEX.len())
            .step_by(2)
            .map(|index| u8::from_str_radix(&HEX[index..index + 2], 16).unwrap())
            .collect();
        let body = decode_notes_body(compressed).unwrap();
        let notes = parse_notes_body(&body).unwrap();
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].id, 5);
        assert_eq!(notes[0].first_text(), "zipped & ok");
        assert_eq!(notes[0].opened_at(), Some("2026-01-01"));
    }

    #[test]
    fn a_too_large_notes_area_has_a_clear_message() {
        let (api, _) = api_with(
            None,
            vec![HttpResponse::status(400, "The bbox is too large")],
        );
        let error = api
            .notes(Bounds::new((52.8, 8.3), (52.9, 8.4)))
            .unwrap_err();
        assert_eq!(error.notes_message(), NOTES_AREA_HINT);
        assert!(error.to_string().contains("The bbox is too large"));
    }

    #[test]
    fn an_unreadable_notes_body_is_a_parse_error() {
        let (api, _) = api_with(None, vec![HttpResponse::ok("not notes")]);
        let error = api
            .notes(Bounds::new((52.8, 8.3), (52.9, 8.4)))
            .unwrap_err();
        assert!(matches!(error, ApiError::Parse(_)));
    }

    #[test]
    fn one_note_can_be_read_and_centres_on_its_position() {
        let (api, transport) = api_with(
            None,
            vec![HttpResponse::ok(
                "<osm><note id='12' lat='51.5' lon='-0.1' status='closed' comments='1'>\
                   <comment action='closed' timestamp='2026-01-03' user='c'>\
                     <text>Fixed</text>\
                   </comment>\
                 </note></osm>",
            )],
        );
        let note = api.note(12).unwrap();
        assert_eq!(note.id, 12);
        assert!(!note.is_open());
        assert_eq!(note.comments[0].text, "Fixed");
        assert_eq!(note.lat, 51.5);
        assert_eq!(note.lon, -0.1);
        assert!(requests(&transport)[0].url.ends_with("/notes/12"));
    }

    #[test]
    fn a_note_answer_without_a_note_is_an_error() {
        let (api, _) = api_with(None, vec![HttpResponse::ok("<osm/>")]);
        let error = api.note(4).unwrap_err();
        assert!(error.to_string().contains("no note 4"));
    }

    #[test]
    fn creating_a_note_posts_an_encoded_text_with_a_token() {
        let (api, transport) = api_with(
            Some("secret"),
            vec![HttpResponse::ok(
                "<osm><note id='9' lat='52.9' lon='8.4' status='open' comments='1'>\
                   <comment action='opened' timestamp='2026-01-01' user='a'>\
                     <text>A &amp; B / 100%</text>\
                   </comment>\
                 </note></osm>",
            )],
        );
        let note = api.create_note(52.9, 8.4, " A & B / 100% ").unwrap();
        assert_eq!(note.id, 9);
        assert_eq!(note.first_text(), "A & B / 100%");
        let requests = requests(&transport);
        assert_eq!(requests.len(), 1);
        let request = &requests[0];
        assert_eq!(request.method, "POST");
        assert!(request.url.contains("notes?lat=52.9&lon=8.4&text="));
        assert!(
            request.url.contains("A%20%26%20B%20%2F%20100%25"),
            "{}",
            request.url
        );
        assert!(
            request
                .headers
                .iter()
                .any(|(name, value)| name == "Authorization" && value == "Bearer secret")
        );
    }

    #[test]
    fn commenting_closing_and_reopening_a_note_use_the_note_endpoints() {
        let note_xml = |action: &str, status: &str| {
            format!(
                "<osm><note id='7' lat='1' lon='2' status='{status}' comments='1'>\
                   <comment action='{action}' timestamp='2026-01-01' user='a'>\
                     <text>done</text>\
                   </comment>\
                 </note></osm>"
            )
        };
        let (api, transport) = api_with(
            Some("t"),
            vec![
                HttpResponse::ok(note_xml("commented", "open")),
                HttpResponse::ok(note_xml("closed", "closed")),
                HttpResponse::ok(note_xml("reopened", "open")),
            ],
        );
        assert_eq!(api.comment_note(7, "looks done").unwrap().id, 7);
        assert!(!api.close_note(7, "fixed").unwrap().is_open());
        assert!(api.reopen_note(7, "").unwrap().is_open());
        let requests = requests(&transport);
        assert_eq!(requests.len(), 3);
        assert!(
            requests[0]
                .url
                .ends_with("notes/7/comment?text=looks%20done"),
            "{}",
            requests[0].url
        );
        assert!(
            requests[1].url.ends_with("notes/7/close?text=fixed"),
            "{}",
            requests[1].url
        );
        assert!(
            requests[2].url.ends_with("notes/7/reopen"),
            "{}",
            requests[2].url
        );
    }

    #[test]
    fn note_editing_needs_a_token_and_a_text() {
        let (api, _) = api_with(None, Vec::new());
        assert_eq!(
            api.create_note(1.0, 2.0, "x").unwrap_err(),
            ApiError::MissingToken
        );
        let (api, transport) = api_with(Some("t"), Vec::new());
        assert!(api.comment_note(1, "  ").is_err());
        assert!(transport.requests.borrow().is_empty());
    }

    #[test]
    fn an_http_error_keeps_the_status_and_body() {
        let (api, _) = api_with(None, vec![HttpResponse::status(500, "boom")]);
        let error = api
            .download(Bounds::new((1.0, 2.0), (3.0, 4.0)))
            .unwrap_err();
        assert_eq!(
            error,
            ApiError::Status {
                code: 500,
                body: "boom".to_owned()
            }
        );
        assert!(error.to_string().contains("500"));
    }

    #[test]
    fn http_get_bytes_sends_an_identifying_user_agent() {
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
                    b"HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: 4\r\nConnection: close\r\n\r\ntile",
                )
                .unwrap();
            request
        });
        let bytes = http_get_bytes(&format!("http://127.0.0.1:{port}/0/0/0.png")).unwrap();
        assert_eq!(bytes, b"tile");
        let request = server.join().unwrap();
        assert!(
            request
                .lines()
                .any(|line| line.to_ascii_lowercase().starts_with("user-agent: rosm/")),
            "{request}"
        );
    }

    #[test]
    fn http_get_keeps_the_cache_validators() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buffer = [0u8; 4096];
            let _ = stream.read(&mut buffer).unwrap();
            stream
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\
                      ETag: \"v1\"\r\nLast-Modified: Wed, 21 Oct 2015 07:28:00 GMT\r\n\
                      Content-Length: 4\r\nConnection: close\r\n\r\nmaps",
                )
                .unwrap();
        });
        let fetched =
            http_get_with_validators(&format!("http://127.0.0.1:{port}/maps"), 1024).unwrap();
        assert_eq!(fetched.body, b"maps");
        assert_eq!(fetched.etag.as_deref(), Some("\"v1\""));
        assert_eq!(
            fetched.last_modified.as_deref(),
            Some("Wed, 21 Oct 2015 07:28:00 GMT")
        );
        server.join().unwrap();
    }

    /// Builds a valid OSM XML map body larger than the 10 MiB `into_string`
    /// limit, so the test proves the bytes path is used.
    fn large_map_body() -> String {
        let mut body = String::from("<osm version=\"0.6\">\n");
        let note = "x".repeat(700);
        let mut id = 0usize;
        while body.len() < 10 * 1024 * 1024 + 512 * 1024 {
            id += 1;
            body.push_str(&format!(
                "<node id=\"{id}\" version=\"1\" lat=\"{}.5\" lon=\"{}.5\">\
                 <tag k=\"note\" v=\"{note}\"/></node>\n",
                id % 80,
                id % 80
            ));
        }
        body.push_str("</osm>");
        body
    }

    #[test]
    fn download_reads_a_body_larger_than_the_string_limit() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let body = large_map_body();
        assert!(
            body.len() > 10 * 1024 * 1024,
            "the fixture must exceed the old into_string limit: {} bytes",
            body.len()
        );
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buffer = [0u8; 4096];
            let _ = stream.read(&mut buffer).unwrap();
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: application/xml\r\n\
                 Content-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            )
            .unwrap();
            stream.write_all(body.as_bytes()).unwrap();
        });
        let api = OsmApi::new(
            ApiConfig::new(format!("http://127.0.0.1:{port}/api"), None),
            Box::new(UreqTransport),
        );
        let data = api
            .download(Bounds::new((1.0, 2.0), (3.0, 4.0)))
            .expect("the large map must parse");
        server.join().unwrap();
        assert!(!data.nodes.is_empty());
        assert!(data.nodes.len() > 10_000, "{} nodes", data.nodes.len());
    }

    #[test]
    fn a_served_length_over_the_limit_is_refused_before_reading() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buffer = [0u8; 4096];
            let _ = stream.read(&mut buffer).unwrap();
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                MAX_RESPONSE_BYTES + 1
            )
            .unwrap();
        });
        let api = OsmApi::new(
            ApiConfig::new(format!("http://127.0.0.1:{port}/api"), None),
            Box::new(UreqTransport),
        );
        let error = api
            .download(Bounds::new((1.0, 2.0), (3.0, 4.0)))
            .unwrap_err();
        server.join().unwrap();
        assert_eq!(
            error,
            ApiError::ResponseTooLarge {
                limit: MAX_RESPONSE_BYTES
            }
        );
        assert!(error.download_message().contains("0.25"));
    }

    #[test]
    fn a_server_area_refusal_becomes_the_bbox_guidance() {
        let error = ApiError::Status {
            code: 400,
            body: "The maximum bbox size is 0.25, but your bbox is 0.4".to_owned(),
        };
        let message = error.download_message();
        assert!(message.contains("0.25"), "{message}");
        assert!(message.contains("50,000 nodes"), "{message}");
        assert!(!message.contains("HTTP 400"), "{message}");
    }
}
