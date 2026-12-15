//! Loopback HTTP JSON API over the agent command surface.
//!
//! `POST /api/v1/<method>` with a JSON parameter object, and `GET` for the
//! read-only methods (`state`, `objects`, `events`, `search`, `validate`).
//!
//! Security, all enforced here:
//!
//! - the listener binds `127.0.0.1` only, never a public interface;
//! - every route needs `Authorization: Bearer <token>`, checked before the
//!   method is looked at;
//! - a JSON body is capped at [`DEFAULT_MAX_BODY_BYTES`] and must carry a
//!   `Content-Length` (chunked uploads are not read);
//! - `open`/`save` path rules live in [`AgentSession`], not in this transport.
//!
//! `events?since=<rev>&wait=<seconds>` long-polls on the session revision with
//! a condition variable, so an agent can wait for the next edit without a
//! queue of its own. Waits are capped at [`MAX_EVENT_WAIT_SECONDS`].

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};

use super::{
    AgentError, AgentErrorCode, AgentResponse, AgentSession, EventsReply, MAX_EVENT_WAIT_SECONDS,
    READ_METHODS,
};

/// The documented route prefix.
pub const API_PREFIX: &str = "/api/v1/";

/// The largest JSON body the API reads, in bytes.
pub const DEFAULT_MAX_BODY_BYTES: usize = 1024 * 1024;

/// The longest request line plus headers.
pub const MAX_REQUEST_BYTES: usize = 16 * 1024;

/// How long a connection may take to send its request.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// The shared session plus the condition variable long-polling waits on.
pub struct AgentHandle {
    session: Mutex<AgentSession>,
    changed: Condvar,
}

impl AgentHandle {
    pub fn new(session: AgentSession) -> Arc<Self> {
        Arc::new(Self {
            session: Mutex::new(session),
            changed: Condvar::new(),
        })
    }

    pub fn lock(&self) -> MutexGuard<'_, AgentSession> {
        self.session
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Runs one call and wakes any long-poll waiters when the revision moved.
    pub fn call(&self, method: &str, params: Value) -> AgentResponse {
        let mut session = self.lock();
        let before = session.revision();
        let response = session.call(method, params);
        let changed = session.revision() != before;
        drop(session);
        if changed {
            self.changed.notify_all();
        }
        response
    }

    /// Long-polls for an event after `since`, up to `wait`.
    pub fn wait_events(&self, since: u64, wait: Duration, limit: usize) -> EventsReply {
        let deadline = Instant::now() + wait.min(Duration::from_secs(MAX_EVENT_WAIT_SECONDS));
        let mut session = self.lock();
        loop {
            let events = session.events_since(since, limit);
            let revision = session.revision();
            if !events.is_empty() || Instant::now() >= deadline {
                return EventsReply {
                    revision,
                    events,
                    timed_out: events_empty_marker(&session, since, wait),
                };
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            let (guard, _) = self
                .changed
                .wait_timeout(session, remaining)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            session = guard;
        }
    }
}

/// The `timed_out` flag: a wait that expired with nothing new to report.
fn events_empty_marker(session: &AgentSession, since: u64, wait: Duration) -> bool {
    wait > Duration::ZERO && session.events_since(since, 1).is_empty()
}

/// One running listener.
pub struct AgentHttpServer {
    port: u16,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl AgentHttpServer {
    /// Binds `127.0.0.1:port` (0 picks a free port) and serves the session.
    pub fn start(
        session: Arc<AgentHandle>,
        port: u16,
        token: impl Into<String>,
    ) -> Result<Self, String> {
        Self::start_with(session, port, token, DEFAULT_MAX_BODY_BYTES)
    }

    /// [`Self::start`] with an explicit body cap.
    pub fn start_with(
        session: Arc<AgentHandle>,
        port: u16,
        token: impl Into<String>,
        max_body: usize,
    ) -> Result<Self, String> {
        let listener = TcpListener::bind(("127.0.0.1", port))
            .map_err(|error| format!("Cannot listen on 127.0.0.1:{port}: {error}"))?;
        listener
            .set_nonblocking(true)
            .map_err(|error| format!("Cannot configure the listener: {error}"))?;
        let bound = listener
            .local_addr()
            .map_err(|error| format!("Cannot read the listener address: {error}"))?
            .port();
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = Arc::clone(&stop);
        let token = token.into();
        let handle = std::thread::spawn(move || {
            while !thread_stop.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let session = Arc::clone(&session);
                        let token = token.clone();
                        std::thread::spawn(move || {
                            handle_connection(stream, &session, &token, max_body);
                        });
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    Err(_) => break,
                }
            }
        });
        Ok(Self {
            port: bound,
            stop,
            handle: Some(handle),
        })
    }

    /// The port actually bound, useful when the caller passed 0.
    pub fn bound_port(&self) -> u16 {
        self.port
    }

    /// Stops accepting and joins the accept thread.
    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for AgentHttpServer {
    fn drop(&mut self) {
        self.stop();
    }
}

/// One parsed HTTP request.
struct Request {
    method: String,
    target: String,
    headers: BTreeMap<String, String>,
    body: Vec<u8>,
}

fn handle_connection(
    mut stream: TcpStream,
    session: &Arc<AgentHandle>,
    token: &str,
    max_body: usize,
) {
    let _ = stream.set_read_timeout(Some(REQUEST_TIMEOUT));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(60)));
    let response = match read_request(&mut stream, max_body) {
        Ok(request) => process_request(&request, session, token),
        Err(error) => error_response(error),
    };
    let body = serde_json::to_vec(&response.body).unwrap_or_else(|_| b"{}".to_vec());
    let status = response.status;
    let reason = reason_phrase(status);
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json; charset=utf-8\r\n\
         Content-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(&body);
    let _ = stream.flush();
}

/// Reads the request line, headers and a bounded body.
fn read_request(stream: &mut TcpStream, max_body: usize) -> Result<Request, AgentError> {
    let mut reader = BufReader::new(stream.try_clone().map_err(|error| {
        AgentError::new(AgentErrorCode::Internal, format!("cannot read the request: {error}"))
    })?);
    let mut total = 0usize;
    let mut line = String::new();
    reader
        .read_line(&mut line)
        .map_err(|error| AgentError::new(AgentErrorCode::BadRequest, error.to_string()))?;
    total += line.len();
    let mut parts = line.split_whitespace();
    let method = parts.next().unwrap_or("").to_owned();
    let target = parts.next().unwrap_or("").to_owned();
    if method.is_empty() || target.is_empty() {
        return Err(AgentError::new(
            AgentErrorCode::BadRequest,
            "malformed HTTP request line",
        ));
    }
    let mut headers = BTreeMap::new();
    for _ in 0..64 {
        line.clear();
        reader
            .read_line(&mut line)
            .map_err(|error| AgentError::new(AgentErrorCode::BadRequest, error.to_string()))?;
        total += line.len();
        if total > MAX_REQUEST_BYTES {
            return Err(AgentError::new(
                AgentErrorCode::BadRequest,
                format!("the request headers are over the {MAX_REQUEST_BYTES}-byte limit"),
            ));
        }
        if line == "\r\n" || line == "\n" || line.is_empty() {
            break;
        }
        let Some((name, value)) = line.split_once(':') else {
            return Err(AgentError::new(
                AgentErrorCode::BadRequest,
                "malformed HTTP header",
            ));
        };
        headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_owned());
    }
    if headers
        .get("transfer-encoding")
        .is_some_and(|value| !value.eq_ignore_ascii_case("identity"))
    {
        return Err(AgentError::new(
            AgentErrorCode::BadRequest,
            "chunked request bodies are not supported; send Content-Length",
        ));
    }
    let mut body = Vec::new();
    if method == "POST" {
        let length: usize = headers
            .get("content-length")
            .ok_or_else(|| {
                AgentError::new(
                    AgentErrorCode::BadRequest,
                    "a POST body needs a Content-Length header",
                )
            })?
            .parse()
            .map_err(|_| {
                AgentError::new(AgentErrorCode::BadRequest, "Content-Length is not a number")
            })?;
        if length > max_body {
            return Err(AgentError::new(
                AgentErrorCode::PayloadTooLarge,
                format!("the body is {length} bytes, over the {max_body}-byte limit"),
            ));
        }
        body.resize(length, 0);
        reader
            .read_exact(&mut body)
            .map_err(|error| AgentError::new(AgentErrorCode::BadRequest, error.to_string()))?;
    }
    Ok(Request {
        method,
        target,
        headers,
        body,
    })
}

/// What the connection answers: an HTTP status and the JSON document.
struct HttpResponse {
    status: u16,
    body: Value,
}

fn error_response(error: AgentError) -> HttpResponse {
    HttpResponse {
        status: error.code.http_status(),
        body: json!({
            "api": super::AGENT_API_VERSION,
            "error": error,
        }),
    }
}

fn process_request(
    request: &Request,
    session: &Arc<AgentHandle>,
    token: &str,
) -> HttpResponse {
    // Authentication comes first: an unauthenticated caller learns nothing
    // about which methods exist.
    let authorized = request
        .headers
        .get("authorization")
        .and_then(|value| {
            let (scheme, rest) = value.split_once(' ')?;
            matches!(scheme.to_ascii_lowercase().as_str(), "bearer" | "token")
                .then(|| rest.trim())
        })
        .is_some_and(|given| token_matches(given, token));
    if !authorized {
        return error_response(AgentError::new(
            AgentErrorCode::Unauthorized,
            "send Authorization: Bearer <token>",
        ));
    }
    let (path, query) = match request.target.split_once('?') {
        Some((path, query)) => (path, query),
        None => (request.target.as_str(), ""),
    };
    let Some(method) = path.strip_prefix(API_PREFIX) else {
        return error_response(AgentError::new(
            AgentErrorCode::BadRequest,
            format!("unknown route {}; use {API_PREFIX}<method>", request.target),
        ));
    };
    let method = method.trim_end_matches('/');
    if method.is_empty() || method.contains('/') {
        return error_response(AgentError::new(
            AgentErrorCode::BadRequest,
            format!("unknown route {}; use {API_PREFIX}<method>", request.target),
        ));
    }
    if !super::METHODS.contains(&method) {
        return error_response(AgentError::new(
            AgentErrorCode::UnknownMethod,
            format!(
                "unknown method {method:?}; known methods: {}",
                super::METHODS.join(", ")
            ),
        ));
    }
    let params = match request.method.as_str() {
        "GET" => {
            if !READ_METHODS.contains(&method) {
                return error_response(AgentError::new(
                    AgentErrorCode::BadRequest,
                    format!("{method} changes the document; use POST"),
                ));
            }
            match query_params(method, query) {
                Ok(params) => params,
                Err(error) => return error_response(error),
            }
        }
        "POST" => {
            if request.body.is_empty() {
                json!({})
            } else {
                match serde_json::from_slice::<Value>(&request.body) {
                    Ok(Value::Object(map)) => Value::Object(map),
                    Ok(Value::Null) => json!({}),
                    Ok(_) => {
                        return error_response(AgentError::new(
                            AgentErrorCode::BadRequest,
                            "the body must be a JSON object of parameters",
                        ));
                    }
                    Err(error) => {
                        return error_response(AgentError::new(
                            AgentErrorCode::BadRequest,
                            format!("the body is not JSON: {error}"),
                        ));
                    }
                }
            }
        }
        other => {
            return error_response(AgentError::new(
                AgentErrorCode::BadRequest,
                format!("HTTP method {other} is not supported; use GET or POST"),
            ));
        }
    };
    let response = if method == "events" {
        let since = params.get("since").and_then(Value::as_u64).unwrap_or(0);
        let wait = params
            .get("wait")
            .and_then(Value::as_u64)
            .unwrap_or(0)
            .min(MAX_EVENT_WAIT_SECONDS);
        let limit = params
            .get("limit")
            .and_then(Value::as_u64)
            .map(|limit| limit as usize)
            .unwrap_or(100)
            .min(super::MAX_EVENT_LOG);
        let reply = session.wait_events(since, Duration::from_secs(wait), limit);
        AgentResponse {
            api: super::AGENT_API_VERSION,
            revision: reply.revision,
            result: Some(serde_json::to_value(reply).unwrap_or(Value::Null)),
            error: None,
        }
    } else {
        session.call(method, params)
    };
    match &response.error {
        Some(error) => HttpResponse {
            status: error.code.http_status(),
            body: serde_json::to_value(&response).unwrap_or(Value::Null),
        },
        None => HttpResponse {
            status: 200,
            body: serde_json::to_value(&response).unwrap_or(Value::Null),
        },
    }
}

fn token_matches(given: &str, expected: &str) -> bool {
    let given = given.as_bytes();
    let expected = expected.as_bytes();
    if given.len() != expected.len() {
        return false;
    }
    let mut difference = 0u8;
    for (a, b) in given.iter().zip(expected) {
        difference |= a ^ b;
    }
    difference == 0
}

fn reason_phrase(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        411 => "Length Required",
        413 => "Payload Too Large",
        422 => "Unprocessable Entity",
        500 => "Internal Server Error",
        503 => "Service Unavailable",
        _ => "Error",
    }
}

/// Maps a GET query string to the method's parameter object.
fn query_params(method: &str, query: &str) -> Result<Value, AgentError> {
    let mut values: BTreeMap<String, String> = BTreeMap::new();
    for pair in query.split('&').filter(|pair| !pair.is_empty()) {
        let (key, value) = match pair.split_once('=') {
            Some((key, value)) => (percent_decode(key), percent_decode(value)),
            None => (percent_decode(pair), String::new()),
        };
        values.insert(key, value);
    }
    let mut params = Map::new();
    let known: &[&str] = match method {
        "state" | "validate" => &[],
        "objects" => &["bbox", "ids", "selection", "limit", "offset", "include_deleted"],
        "events" => &["since", "wait", "limit"],
        "search" => &["query", "select", "limit"],
        other => {
            return Err(AgentError::new(
                AgentErrorCode::UnknownMethod,
                format!("unknown method {other:?}"),
            ));
        }
    };
    for (key, value) in values {
        if !known.contains(&key.as_str()) {
            return Err(AgentError::new(
                AgentErrorCode::InvalidParams,
                format!("unknown query parameter {key:?} for {method}"),
            ));
        }
        let parsed = match key.as_str() {
            "bbox" => {
                let parts: Vec<f64> = value
                    .split(',')
                    .map(|part| part.trim().parse::<f64>())
                    .collect::<Result<_, _>>()
                    .map_err(|_| {
                        AgentError::new(
                            AgentErrorCode::InvalidParams,
                            "bbox needs minlat,minlon,maxlat,maxlon",
                        )
                    })?;
                if parts.len() != 4 {
                    return Err(AgentError::new(
                        AgentErrorCode::InvalidParams,
                        "bbox needs minlat,minlon,maxlat,maxlon",
                    ));
                }
                json!({"min_lat": parts[0], "min_lon": parts[1], "max_lat": parts[2], "max_lon": parts[3]})
            }
            "ids" => Value::Array(
                value
                    .split(',')
                    .filter(|part| !part.is_empty())
                    .map(|part| Value::String(part.to_owned()))
                    .collect(),
            ),
            "selection" | "include_deleted" | "select" => {
                Value::Bool(matches!(value.as_str(), "1" | "true" | "yes"))
            }
            "limit" | "offset" | "since" | "wait" => {
                let number: u64 = value.parse().map_err(|_| {
                    AgentError::new(
                        AgentErrorCode::InvalidParams,
                        format!("{key} must be a non-negative number"),
                    )
                })?;
                json!(number)
            }
            _ => Value::String(value),
        };
        params.insert(key, parsed);
    }
    Ok(Value::Object(params))
}

/// Decodes `%XX` escapes and `+` as space.
pub fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'+' => {
                out.push(b' ');
                index += 1;
            }
            b'%' if index + 2 < bytes.len() => {
                match (hex(bytes[index + 1]), hex(bytes[index + 2])) {
                    (Some(high), Some(low)) => {
                        out.push(high << 4 | low);
                        index += 3;
                    }
                    _ => {
                        out.push(bytes[index]);
                        index += 1;
                    }
                }
            }
            byte => {
                out.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::{DEFAULT_SCREENSHOT_SIZE, EditReply, StateReply};
    use crate::model::{DataSet, Node};
    use std::io::Write as _;
    use std::path::PathBuf;

    const TOKEN: &str = "test-token";

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "rosm-agent-http-{name}-{}",
            std::process::id()
        ));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn session(write_dir: Option<&PathBuf>) -> AgentSession {
        let mut data = DataSet::default();
        data.insert_node(Node::new(1, 52.5, 13.4));
        data.insert_node(Node::new(2, 52.5001, 13.4001));
        let mut session = AgentSession::from_data(data);
        session.editor_mut().add_way(&[1, 2]).unwrap();
        if let Some(dir) = write_dir {
            session = session.with_write_dir(dir);
        }
        session
    }

    fn start(write_dir: Option<&PathBuf>) -> (AgentHttpServer, Arc<AgentHandle>) {
        let handle = AgentHandle::new(session(write_dir));
        let server = AgentHttpServer::start(Arc::clone(&handle), 0, TOKEN).unwrap();
        (server, handle)
    }

    /// Sends one raw request and returns the status and the body.
    fn raw(port: u16, request: &str) -> (u16, String) {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        stream.write_all(request.as_bytes()).unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        let status = response
            .split_whitespace()
            .nth(1)
            .and_then(|status| status.parse().ok())
            .unwrap_or(0);
        let body = response
            .split_once("\r\n\r\n")
            .map(|(_, body)| body.to_owned())
            .unwrap_or_default();
        (status, body)
    }

    fn get(port: u16, path: &str) -> (u16, String) {
        raw(
            port,
            &format!(
                "GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {TOKEN}\r\n\r\n"
            ),
        )
    }

    fn post(port: u16, path: &str, body: &str) -> (u16, String) {
        raw(
            port,
            &format!(
                "POST {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {TOKEN}\r\n\
                 Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            ),
        )
    }

    fn value(body: &str) -> Value {
        serde_json::from_str(body).expect("the API answers JSON")
    }

    #[test]
    fn state_and_objects_over_a_real_port() {
        let (server, _handle) = start(None);
        let port = server.bound_port();
        let (status, body) = get(port, "/api/v1/state");
        assert_eq!(status, 200);
        let state: StateReply = serde_json::from_value(value(&body)["result"].clone()).unwrap();
        assert_eq!(state.layers.len(), 1);
        assert_eq!(state.layers[0].count, 3);

        let (status, body) = get(port, "/api/v1/objects?ids=way/-1&limit=10");
        assert_eq!(status, 200);
        let reply = &value(&body)["result"];
        assert_eq!(reply["ways"].as_array().unwrap().len(), 1);
        assert_eq!(reply["total"], 1);
    }

    #[test]
    fn edit_a_building_then_undo() {
        let (server, _handle) = start(None);
        let port = server.bound_port();
        let body = json!({"ops": [{
            "op": "add_way",
            "nodes": [
                {"lat": 52.51, "lon": 13.41},
                {"lat": 52.51, "lon": 13.411},
                {"lat": 52.511, "lon": 13.411},
                {"lat": 52.51, "lon": 13.41}
            ],
            "tags": {"building": "yes"},
            "select": true
        }]})
        .to_string();
        let (status, reply) = post(port, "/api/v1/edit", &body);
        assert_eq!(status, 200, "{reply}");
        let edit: EditReply =
            serde_json::from_value(value(&reply)["result"].clone()).unwrap();
        assert_eq!(edit.ways_added.len(), 1);
        assert_eq!(edit.status, "applied");

        let (status, reply) = post(port, "/api/v1/undo", "{}");
        assert_eq!(status, 200);
        let undo: crate::agent::HistoryReply =
            serde_json::from_value(value(&reply)["result"].clone()).unwrap();
        assert!(undo.changed);

        let (_, body) = get(port, "/api/v1/objects?ids=way/-1");
        assert_eq!(value(&body)["result"]["total"], 1, "only the sample way remains");
    }

    #[test]
    fn save_and_open_in_a_temp_dir() {
        let dir = temp_dir("roundtrip");
        let (server, _handle) = start(Some(&dir));
        let port = server.bound_port();
        let file = dir.join("saved.osm");
        let body = json!({"path": file.to_str().unwrap()}).to_string();
        let (status, reply) = post(port, "/api/v1/save", &body);
        assert_eq!(status, 200, "{reply}");
        assert!(file.exists());

        let (status, reply) = post(
            port,
            "/api/v1/open",
            &json!({"path": file.to_str().unwrap()}).to_string(),
        );
        assert_eq!(status, 200, "{reply}");
        assert_eq!(value(&reply)["result"]["ways"], 1);

        // A save outside the opened files and the write dir is refused.
        let (status, reply) = post(port, "/api/v1/save", &json!({"path": "/etc/rosm.osm"}).to_string());
        assert_eq!(status, 403);
        assert_eq!(value(&reply)["error"]["code"], "path_not_allowed");

        // A traversal is refused too.
        let (status, _) = post(
            port,
            "/api/v1/open",
            &json!({"path": "../saved.osm"}).to_string(),
        );
        assert_eq!(status, 403);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn refusals_are_structured_and_change_nothing() {
        let (server, handle) = start(None);
        let port = server.bound_port();
        let revision = handle.lock().revision();
        let (status, reply) = post(
            port,
            "/api/v1/edit",
            &json!({"ops": [{"op": "add_node", "lat": 95.0, "lon": 0.0}]}).to_string(),
        );
        assert_eq!(status, 422);
        let error = &value(&reply)["error"];
        assert_eq!(error["code"], "refused");
        assert!(error["message"].as_str().unwrap().contains("invalid node coordinate"));
        assert_eq!(handle.lock().revision(), revision);

        let (status, reply) = post(
            port,
            "/api/v1/edit",
            &json!({"ops": [{"op": "add_way", "nodes": [{"ref": "nope"}]}]}).to_string(),
        );
        assert_eq!(status, 422);
        assert!(value(&reply)["error"]["message"]
            .as_str()
            .unwrap()
            .contains("unknown ref"));
    }

    #[test]
    fn every_route_needs_the_token() {
        let (server, _handle) = start(None);
        let port = server.bound_port();
        for request in [
            "GET /api/v1/state HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n".to_owned(),
            "GET /api/v1/state HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer wrong\r\n\r\n"
                .to_owned(),
            format!(
                "POST /api/v1/undo HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Basic {TOKEN}\r\nContent-Length: 2\r\n\r\n{{}}"
            ),
        ] {
            let (status, body) = raw(port, &request);
            assert_eq!(status, 401, "{body}");
            assert_eq!(value(&body)["error"]["code"], "unauthorized");
        }
        let (status, _) = get(port, "/api/v1/state");
        assert_eq!(status, 200);
    }

    #[test]
    fn an_oversized_body_is_rejected_before_it_is_read() {
        let handle = AgentHandle::new(session(None));
        let server = AgentHttpServer::start_with(Arc::clone(&handle), 0, TOKEN, 64).unwrap();
        let port = server.bound_port();
        let body = "x".repeat(65);
        let (status, reply) = post(port, "/api/v1/edit", &body);
        assert_eq!(status, 413);
        assert_eq!(value(&reply)["error"]["code"], "payload_too_large");
    }

    #[test]
    fn events_long_poll_wakes_up_on_an_edit() {
        let (server, handle) = start(None);
        let port = server.bound_port();
        let editor = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(150));
            handle.call("edit", json!({"ops": [{"op": "add_node", "lat": 1.0, "lon": 2.0}]}));
        });
        let started = Instant::now();
        let (status, reply) = get(port, "/api/v1/events?since=0&wait=5");
        assert_eq!(status, 200);
        assert!(started.elapsed() < Duration::from_secs(5));
        let reply: EventsReply = serde_json::from_value(value(&reply)["result"].clone()).unwrap();
        assert!(!reply.timed_out);
        assert!(reply.events.iter().any(|event| event.kind == "edit"));
        editor.join().unwrap();
        drop(server);
    }

    #[test]
    fn unknown_methods_and_bad_json_are_reported() {
        let (server, _handle) = start(None);
        let port = server.bound_port();
        let (status, reply) = post(port, "/api/v1/teleport", "{}");
        assert_eq!(status, 404);
        assert_eq!(value(&reply)["error"]["code"], "unknown_method");

        let (status, reply) = post(port, "/api/v1/state", "{not json");
        assert_eq!(status, 400);
        assert_eq!(value(&reply)["error"]["code"], "bad_request");

        let (status, reply) = post(port, "/api/v1/objects", "[1,2]");
        assert_eq!(status, 400);
        assert_eq!(value(&reply)["error"]["code"], "bad_request");

        let (status, reply) = post(port, "/api/v1/edit", r#"{"ops": [{"op": "fly"}]}"#);
        assert_eq!(status, 400);
        assert_eq!(value(&reply)["error"]["code"], "invalid_params");
    }

    #[test]
    fn a_get_cannot_edit() {
        let (server, _handle) = start(None);
        let (status, reply) = get(server.bound_port(), "/api/v1/edit?ops=[]");
        assert_eq!(status, 400);
        assert_eq!(value(&reply)["error"]["code"], "bad_request");
    }

    #[test]
    fn get_parses_objects_and_events_query_parameters() {
        let (server, _handle) = start(None);
        let port = server.bound_port();
        let (status, reply) = get(
            port,
            "/api/v1/objects?bbox=52.4,13.3,52.6,13.5&limit=2&offset=0",
        );
        assert_eq!(status, 200);
        assert_eq!(value(&reply)["result"]["total"], 3);
        assert_eq!(value(&reply)["result"]["returned"], 2);

        let (status, reply) = get(port, "/api/v1/objects?bbox=1,2,3");
        assert_eq!(status, 400);
        assert_eq!(value(&reply)["error"]["code"], "invalid_params");

        let (status, reply) = get(port, "/api/v1/objects?nonsense=1");
        assert_eq!(status, 400);
        assert_eq!(value(&reply)["error"]["code"], "invalid_params");

        let (status, reply) = get(port, "/api/v1/events?wait=0");
        assert_eq!(status, 200);
        assert_eq!(value(&reply)["result"]["timed_out"], false);
    }

    #[test]
    fn the_prefix_route_and_method_limits_are_enforced() {
        let (server, _handle) = start(None);
        let port = server.bound_port();
        let (status, reply) = get(port, "/api/other/state");
        assert_eq!(status, 400);
        assert_eq!(value(&reply)["error"]["code"], "bad_request");

        let (status, reply) = raw(
            port,
            &format!(
                "DELETE /api/v1/state HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer {TOKEN}\r\n\r\n"
            ),
        );
        assert_eq!(status, 400);
        assert_eq!(value(&reply)["error"]["code"], "bad_request");
    }

    #[test]
    fn percent_decoding_handles_escapes_and_plus() {
        assert_eq!(percent_decode("a%20b+c"), "a b c");
        assert_eq!(percent_decode("%C3%A9"), "é");
        assert_eq!(percent_decode("%zz"), "%zz");
        assert_eq!(percent_decode("100%"), "100%");
    }

    #[test]
    fn tokens_compare_exactly() {
        assert!(token_matches("secret", "secret"));
        assert!(!token_matches("secret", "secreT"));
        assert!(!token_matches("secret ", "secret"));
        assert!(!token_matches("", "secret"));
    }

    #[test]
    fn the_body_cap_default_is_one_mebibyte() {
        assert_eq!(DEFAULT_MAX_BODY_BYTES, 1024 * 1024);
        assert_eq!(DEFAULT_SCREENSHOT_SIZE, (1_024, 768));
    }
}
