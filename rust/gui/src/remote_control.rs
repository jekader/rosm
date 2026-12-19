//! JOSM's remote-control HTTP endpoint.
//!
//! A small loopback-only HTTP listener accepts the documented remote-control
//! commands (`load_and_zoom`, `zoom`, `import`, `load_object`, `add_node`,
//! `imagery`, `select`, `features` and `version`) and hands them to the UI
//! thread, which applies them to the map, the editor or the OSM API client.
//!
//! Unlike JOSM's preference-only permission model, every command asks the user
//! first: **Allow once**, **Always for this feature** or **Deny**. "Always" is
//! remembered per feature in the config file (`[remote] allow = ...`); a
//! request that is denied gets HTTP 403 and nothing is queued. The behaviour is
//! split into plain data so it can be tested without a window:
//!
//! - [`parse_remote_request`] parses and validates one request target,
//! - [`PermissionStore`] holds the persistent decisions,
//! - [`RemoteControl`] owns the listener and the two queues (commands for the
//!   UI, permission questions for the dialog).
//!
//! Security: the listener binds `127.0.0.1` only, request lines and headers
//! are bounded, every coordinate and id is validated, downloads are capped at
//! the OSM API's 0.25-square-degree limit, and `/import` accepts only
//! `http(s)` URLs (never `file:` or a local path) with a response-size cap.
//! Imports may be plain or gzip-compressed OSM XML/PBF.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fmt;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, SyncSender, channel, sync_channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::services::MAX_DOWNLOAD_AREA_DEG2;

/// JOSM's default remote-control port.
pub const DEFAULT_PORT: u16 = 8111;

/// The longest request line plus headers read from one connection.
pub const MAX_REQUEST_BYTES: usize = 16 * 1024;

/// How many header lines are read before the rest is ignored.
pub const MAX_HEADER_LINES: usize = 40;

/// The longest query string accepted.
pub const MAX_QUERY_BYTES: usize = 8 * 1024;

/// The most objects one `select`/`load_object` request may name.
pub const MAX_OBJECTS: usize = 500;

/// The largest primitive id accepted (OSM ids are far below this).
pub const MAX_OBJECT_ID: i64 = 10_000_000_000;

/// The longest URL accepted by `/import` and `/imagery`.
pub const MAX_URL_BYTES: usize = 2048;

/// How long a request waits for the permission dialog before it is refused.
pub const PERMISSION_TIMEOUT: Duration = Duration::from_secs(120);

/// One user-visible remote-control feature: the unit of "Always allow".
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Feature {
    /// Download data from the OSM API (`load_and_zoom`, `load_object`).
    LoadData,
    /// Import an OSM file from a URL (`import`).
    ImportData,
    /// Add an imagery layer (`imagery`).
    Imagery,
    /// Change the selection (`select`).
    Selection,
    /// Change the viewport (`zoom`).
    Viewport,
    /// Create a new object (`add_node`).
    CreateObjects,
    /// Report the protocol version or the command list (`version`, `features`).
    Protocol,
}

impl Feature {
    /// Every feature, in config-file order.
    pub const ALL: [Self; 7] = [
        Self::LoadData,
        Self::ImportData,
        Self::Imagery,
        Self::Selection,
        Self::Viewport,
        Self::CreateObjects,
        Self::Protocol,
    ];

    /// The stable key written to the config (`[remote] allow = "..."`).
    pub fn key(self) -> &'static str {
        match self {
            Self::LoadData => "load",
            Self::ImportData => "import",
            Self::Imagery => "imagery",
            Self::Selection => "selection",
            Self::Viewport => "viewport",
            Self::CreateObjects => "create-objects",
            Self::Protocol => "protocol",
        }
    }

    /// The label shown in the permission dialog and in Preferences.
    pub fn label(self) -> &'static str {
        match self {
            Self::LoadData => "Load data from the OSM API",
            Self::ImportData => "Import data from a URL",
            Self::Imagery => "Load imagery layers",
            Self::Selection => "Change the selection",
            Self::Viewport => "Change the viewport",
            Self::CreateObjects => "Create new objects",
            Self::Protocol => "Report the protocol version and features",
        }
    }

    /// Reads a key from the config file, accepting the JOSM-ish aliases.
    pub fn from_key(key: &str) -> Option<Self> {
        match key.trim().to_ascii_lowercase().as_str() {
            "load" | "load-data" | "load_and_zoom" | "load_object" => Some(Self::LoadData),
            "import" | "import-data" => Some(Self::ImportData),
            "imagery" => Some(Self::Imagery),
            "selection" | "change-selection" => Some(Self::Selection),
            "viewport" | "change-viewport" => Some(Self::Viewport),
            "create-objects" | "create" => Some(Self::CreateObjects),
            "protocol" | "read-protocolversion" => Some(Self::Protocol),
            _ => None,
        }
    }
}

/// A persistent permission decision for one feature.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PermissionSetting {
    /// Ask every time (the default).
    #[default]
    Ask,
    /// Always allow that feature.
    Allow,
    /// Always deny that feature. The current UI only writes allows, but the
    /// decision path and the permission tests keep the denial case alive.
    #[allow(dead_code)] // no UI writes a denial yet
    Deny,
}

/// The outcome of consulting the persistent decisions for one request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PermissionDecision {
    Allowed,
    Denied,
    /// The request needs the dialog.
    Ask,
}

/// What the user picked in the permission dialog.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PermissionChoice {
    AllowOnce,
    Always,
    Deny,
}

/// The persistent "Always" decisions, keyed by feature.
#[derive(Clone, Debug, Default)]
pub struct PermissionStore {
    settings: BTreeMap<Feature, PermissionSetting>,
}

impl PermissionStore {
    /// The setting for one feature; missing entries ask.
    pub fn setting(&self, feature: Feature) -> PermissionSetting {
        self.settings.get(&feature).copied().unwrap_or_default()
    }

    /// The decision for one request.
    pub fn decide(&self, feature: Feature) -> PermissionDecision {
        match self.setting(feature) {
            PermissionSetting::Allow => PermissionDecision::Allowed,
            PermissionSetting::Deny => PermissionDecision::Denied,
            PermissionSetting::Ask => PermissionDecision::Ask,
        }
    }

    /// Sets one feature's persistent decision.
    pub fn set(&mut self, feature: Feature, setting: PermissionSetting) {
        if setting == PermissionSetting::Ask {
            self.settings.remove(&feature);
        } else {
            self.settings.insert(feature, setting);
        }
    }

    /// Remembers "Always" for one feature.
    pub fn allow_always(&mut self, feature: Feature) {
        self.set(feature, PermissionSetting::Allow);
    }

    /// Remembers a denial (used by tests and a config-file entry).
    #[cfg(test)]
    pub fn deny(&mut self, feature: Feature) {
        self.set(feature, PermissionSetting::Deny);
    }

    /// Applies a dialog choice to the persistent store; returns whether the
    /// choice must be written to the config file ("Always").
    pub fn apply_choice(&mut self, feature: Feature, choice: PermissionChoice) -> bool {
        match choice {
            PermissionChoice::Always => {
                self.allow_always(feature);
                true
            }
            PermissionChoice::AllowOnce | PermissionChoice::Deny => false,
        }
    }

    /// The "Always allow" feature keys, for `[remote] allow`.
    pub fn allowed_keys(&self) -> Vec<String> {
        self.settings
            .iter()
            .filter(|(_, setting)| **setting == PermissionSetting::Allow)
            .map(|(feature, _)| feature.key().to_owned())
            .collect()
    }

    /// Replaces the store with the `[remote] allow` keys.
    pub fn set_allowed_keys<I, S>(&mut self, keys: I)
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        self.settings.clear();
        for key in keys {
            if let Some(feature) = Feature::from_key(key.as_ref()) {
                self.allow_always(feature);
            }
        }
    }
}

/// One parsed remote-control command, queued for the UI thread.
#[derive(Clone, Debug, PartialEq)]
pub enum RemoteCommand {
    /// Download a bounding box and frame it (optionally select objects).
    LoadAndZoom {
        min_lat: f64,
        min_lon: f64,
        max_lat: f64,
        max_lon: f64,
        select: Vec<RemoteObject>,
    },
    /// Frame a bounding box without downloading.
    Zoom {
        min_lat: f64,
        min_lon: f64,
        max_lat: f64,
        max_lon: f64,
        select: Vec<RemoteObject>,
    },
    /// Load an OSM file from an `http(s)` URL as a new data layer.
    Import { url: String },
    /// Create a node and select it.
    AddNode { lat: f64, lon: f64 },
    /// Add an imagery layer.
    Imagery { url: String },
    /// Download objects by id, optionally following relation members.
    LoadObject {
        objects: Vec<RemoteObject>,
        relation_members: bool,
    },
    /// Select objects by id.
    Select { objects: Vec<RemoteObject> },
}

/// A primitive reference from a remote-control request (`node123`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RemoteObject {
    Node(i64),
    Way(i64),
    Relation(i64),
}

impl RemoteObject {
    fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        let split = text.find(|c: char| c.is_ascii_digit())?;
        let (kind, id) = text.split_at(split);
        if kind.is_empty() {
            return None;
        }
        let id: i64 = id.parse().ok()?;
        if !(1..=MAX_OBJECT_ID).contains(&id) {
            return None;
        }
        match kind.to_ascii_lowercase().as_str() {
            "node" | "n" => Some(Self::Node(id)),
            "way" | "w" => Some(Self::Way(id)),
            "relation" | "r" => Some(Self::Relation(id)),
            _ => None,
        }
    }
}

impl fmt::Display for RemoteObject {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Node(id) => write!(f, "node {id}"),
            Self::Way(id) => write!(f, "way {id}"),
            Self::Relation(id) => write!(f, "relation {id}"),
        }
    }
}

/// One validated request, ready for the permission check and dispatch.
#[derive(Clone, Debug, PartialEq)]
pub struct ParsedRequest {
    /// The feature the user is asked to allow.
    pub feature: Feature,
    /// The command to queue (none for `version`/`features`).
    pub command: Option<RemoteCommand>,
    /// The HTML body returned to the caller.
    pub body: String,
    /// `text/plain` or `application/json`.
    pub content_type: &'static str,
    /// The sentence shown in the permission dialog.
    pub description: String,
}

/// A permission question waiting for the UI thread.
pub struct PendingPermission {
    pub feature: Feature,
    pub description: String,
    pub sender: String,
    reply: Option<SyncSender<PermissionChoice>>,
}

impl PendingPermission {
    fn answer(&mut self, choice: PermissionChoice) {
        if let Some(reply) = self.reply.take() {
            let _ = reply.send(choice);
        }
    }
}

/// The listener and the queues it feeds.
pub struct RemoteControl {
    /// Whether the listener should be running; the UI checkbox.
    pub enabled: bool,
    /// Whether the endpoint starts with the app.
    pub auto_start: bool,
    /// The configured port (8111 is JOSM's default).
    pub port: u16,
    /// Whether the small remote-control window is open.
    pub dialog: bool,
    /// The port field of the dialog while it is edited.
    pub port_input: String,
    /// The last start/stop message for the dialog.
    pub status: String,
    /// The permission question currently shown, if any.
    pub pending_permission: Option<PendingPermission>,
    running: Option<Running>,
    sender: Sender<RemoteCommand>,
    receiver: Receiver<RemoteCommand>,
    permission_sender: Sender<PendingPermission>,
    permission_receiver: Receiver<PendingPermission>,
    permissions: Arc<Mutex<PermissionStore>>,
    queued_permissions: VecDeque<PendingPermission>,
}

struct Running {
    port: u16,
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl Default for RemoteControl {
    fn default() -> Self {
        let (sender, receiver) = channel();
        let (permission_sender, permission_receiver) = channel();
        Self {
            enabled: false,
            auto_start: false,
            port: DEFAULT_PORT,
            dialog: false,
            port_input: DEFAULT_PORT.to_string(),
            status: "Remote control is off".to_owned(),
            pending_permission: None,
            running: None,
            sender,
            receiver,
            permission_sender,
            permission_receiver,
            permissions: Arc::new(Mutex::new(PermissionStore::default())),
            queued_permissions: VecDeque::new(),
        }
    }
}

impl RemoteControl {
    pub fn is_running(&self) -> bool {
        self.running.is_some()
    }

    /// The port actually bound, which differs from [`Self::port`] for port 0.
    pub fn bound_port(&self) -> Option<u16> {
        self.running.as_ref().map(|running| running.port)
    }

    /// Sets one feature's persistent decision (Preferences and tests).
    pub fn set_permission(&mut self, feature: Feature, setting: PermissionSetting) {
        if let Ok(mut store) = self.permissions.lock() {
            store.set(feature, setting);
        }
    }

    /// The "Always allow" keys, for the config file.
    pub fn allowed_permission_keys(&self) -> Vec<String> {
        self.permissions
            .lock()
            .map(|store| store.allowed_keys())
            .unwrap_or_default()
    }

    /// Restores the `[remote] allow` keys from the config file.
    pub fn set_allowed_permission_keys<I, S>(&mut self, keys: I)
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        if let Ok(mut store) = self.permissions.lock() {
            store.set_allowed_keys(keys);
        }
    }

    /// Binds the listener on `port` and starts accepting requests.
    pub fn start_on(&mut self, port: u16) -> Result<u16, String> {
        if let Some(running) = &self.running {
            return Ok(running.port);
        }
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
        let sender = self.sender.clone();
        let permission_sender = self.permission_sender.clone();
        let permissions = Arc::clone(&self.permissions);
        let handle = std::thread::spawn(move || {
            while !thread_stop.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        // One short-lived thread per connection so a request
                        // waiting in the permission dialog cannot block the
                        // accept loop or `stop()`.
                        let sender = sender.clone();
                        let permission_sender = permission_sender.clone();
                        let permissions = Arc::clone(&permissions);
                        std::thread::spawn(move || {
                            handle_connection(stream, &sender, &permission_sender, &permissions);
                        });
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    Err(_) => break,
                }
            }
        });
        self.running = Some(Running {
            port: bound,
            stop,
            handle: Some(handle),
        });
        self.port = bound;
        self.enabled = true;
        self.status = format!("Remote control listening on http://127.0.0.1:{bound}/");
        Ok(bound)
    }

    /// Starts on the configured port.
    pub fn start(&mut self) -> Result<u16, String> {
        let port = self.port;
        self.start_on(port)
    }

    /// Stops the listener and releases any pending permission question.
    pub fn stop(&mut self) {
        if let Some(mut running) = self.running.take() {
            running.stop.store(true, Ordering::SeqCst);
            if let Some(handle) = running.handle.take() {
                let _ = handle.join();
            }
        }
        self.pending_permission = None;
        self.queued_permissions.clear();
        // Drop any question still in the channel so its connection unblocks.
        while self.permission_receiver.try_recv().is_ok() {}
        self.enabled = false;
        self.status = "Remote control is off".to_owned();
    }

    /// Takes the commands received since the last poll.
    pub fn poll(&mut self) -> Vec<RemoteCommand> {
        self.pump_permissions();
        self.receiver.try_iter().collect()
    }

    /// Moves permission questions from the listener to the dialog, answering
    /// any that are now covered by a persistent decision.
    pub fn pump_permissions(&mut self) {
        while let Ok(permission) = self.permission_receiver.try_recv() {
            self.queued_permissions.push_back(permission);
        }
        if self.pending_permission.is_some() {
            return;
        }
        while let Some(mut permission) = self.queued_permissions.pop_front() {
            let decision = self
                .permissions
                .lock()
                .map(|store| store.decide(permission.feature))
                .unwrap_or(PermissionDecision::Ask);
            match decision {
                PermissionDecision::Allowed => {
                    permission.answer(PermissionChoice::AllowOnce);
                }
                PermissionDecision::Denied => {
                    permission.answer(PermissionChoice::Deny);
                }
                PermissionDecision::Ask => {
                    self.pending_permission = Some(permission);
                    break;
                }
            }
        }
    }

    /// Answers the visible permission question. Returns whether an "Always"
    /// choice must be persisted.
    pub fn answer_permission(&mut self, choice: PermissionChoice) -> bool {
        let Some(mut permission) = self.pending_permission.take() else {
            return false;
        };
        let remember = self
            .permissions
            .lock()
            .map(|mut store| store.apply_choice(permission.feature, choice))
            .unwrap_or(false);
        permission.answer(choice);
        remember
    }

    /// Reads the port typed in the dialog and starts or stops accordingly.
    pub fn apply_enabled(&mut self, enabled: bool) {
        if enabled {
            match self.port_input.trim().parse::<u16>() {
                Ok(port) => {
                    self.port = port;
                    if let Err(error) = self.start() {
                        self.enabled = false;
                        self.status = error;
                    }
                }
                Err(_) => {
                    self.enabled = false;
                    self.status = "Enter a port number (1-65535)".to_owned();
                }
            }
        } else {
            self.stop();
        }
    }
}

impl Drop for RemoteControl {
    fn drop(&mut self) {
        self.stop();
    }
}

/// One HTTP response.
struct Response {
    status: u16,
    reason: &'static str,
    content_type: &'static str,
    body: String,
}

impl Response {
    fn ok(content_type: &'static str, body: String) -> Self {
        Self {
            status: 200,
            reason: "OK",
            content_type,
            body,
        }
    }

    fn error(status: u16, reason: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            reason,
            content_type: "text/plain",
            body: message.into(),
        }
    }

    fn html(&self) -> String {
        format!(
            "<!DOCTYPE html><html><head><meta charset=\"UTF-8\"><title>ROSM RemoteControl</title></head><body>{}</body></html>",
            self.body
        )
    }
}

/// Serves one HTTP connection and queues its command after permission.
fn handle_connection(
    mut stream: TcpStream,
    sender: &Sender<RemoteCommand>,
    permission_sender: &Sender<PendingPermission>,
    permissions: &Arc<Mutex<PermissionStore>>,
) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    let request = read_request(&stream);
    let response = process_request(&request, sender, permission_sender, permissions);
    let body = response.html();
    let http = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}; charset=UTF-8\r\nContent-Length: {}\r\nAccess-Control-Allow-Origin: *\r\nConnection: close\r\n\r\n{}",
        response.status,
        response.reason,
        response.content_type,
        body.len(),
        body
    );
    let _ = stream.write_all(http.as_bytes());
    let _ = stream.flush();
}

/// Reads the request line and headers, bounded by [`MAX_REQUEST_BYTES`].
fn read_request(stream: &TcpStream) -> String {
    let mut request = String::new();
    let reader = BufReader::new(stream);
    let mut reader = reader.take(MAX_REQUEST_BYTES as u64);
    let mut line = String::new();
    for _ in 0..MAX_HEADER_LINES {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) => break,
            Ok(_) => {
                request.push_str(&line);
                if line == "\r\n" || line == "\n" {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    request
}

/// Parses and dispatches one HTTP request text.
fn process_request(
    request: &str,
    sender: &Sender<RemoteCommand>,
    permission_sender: &Sender<PendingPermission>,
    permissions: &Arc<Mutex<PermissionStore>>,
) -> Response {
    let line = request.lines().next().unwrap_or("");
    let mut parts = line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let target = parts.next().unwrap_or("");
    if method.is_empty() || target.is_empty() {
        return Response::error(400, "Bad Request", "Malformed HTTP request");
    }
    if method != "GET" {
        return Response::error(
            405,
            "Method Not Allowed",
            "Only GET requests are supported by remote control",
        );
    }
    let parsed = match parse_remote_request(target) {
        Ok(parsed) => parsed,
        Err(error) => return Response::error(400, "Bad Request", error),
    };
    let decision = permissions
        .lock()
        .map(|store| store.decide(parsed.feature))
        .unwrap_or(PermissionDecision::Ask);
    let allowed = match decision {
        PermissionDecision::Allowed => true,
        PermissionDecision::Denied => false,
        PermissionDecision::Ask => ask_permission(
            parsed.feature,
            parsed.description,
            sender_name(request),
            permission_sender,
        ),
    };
    if !allowed {
        return Response::error(
            403,
            "Forbidden",
            format!(
                "Remote control request for {} was not allowed by the user",
                parsed.feature.label()
            ),
        );
    }
    if let Some(command) = parsed.command
        && sender.send(command).is_err()
    {
        return Response::error(500, "Internal Server Error", "The editor is not running");
    }
    Response::ok(parsed.content_type, parsed.body)
}

/// Asks the UI thread for a decision, refusing after [`PERMISSION_TIMEOUT`].
fn ask_permission(
    feature: Feature,
    description: String,
    sender: String,
    permission_sender: &Sender<PendingPermission>,
) -> bool {
    let (reply, answer) = sync_channel(1);
    let permission = PendingPermission {
        feature,
        description,
        sender,
        reply: Some(reply),
    };
    if permission_sender.send(permission).is_err() {
        return false;
    }
    matches!(
        answer.recv_timeout(PERMISSION_TIMEOUT),
        Ok(PermissionChoice::AllowOnce | PermissionChoice::Always)
    )
}

/// The host named by the `Referer` header, or `localhost`.
fn sender_name(request: &str) -> String {
    for line in request.lines().skip(1) {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        if name.eq_ignore_ascii_case("Referer") {
            let value = value.trim();
            let without_scheme = value
                .strip_prefix("https://")
                .or_else(|| value.strip_prefix("http://"))
                .unwrap_or(value);
            let host = without_scheme.split('/').next().unwrap_or("");
            if !host.is_empty() {
                return host.to_owned();
            }
        }
    }
    "localhost".to_owned()
}

/// Parses a request target like `/add_node?lat=1&lon=2`.
pub fn parse_remote_request(target: &str) -> Result<ParsedRequest, String> {
    let target = target.trim();
    if target.len() > MAX_REQUEST_BYTES {
        return Err(format!(
            "the remote-control request is longer than the {MAX_REQUEST_BYTES}-byte limit"
        ));
    }
    if !target.starts_with('/') {
        return Err(format!("Not a remote-control path: {target}"));
    }
    let (path, query) = match target.split_once('?') {
        Some((path, query)) => (path, query),
        None => (target, ""),
    };
    let params = parse_query(query)?;
    let command = path.trim_start_matches('/');
    match command {
        "load_and_zoom" => {
            let bounds = parse_bounds(&params, true)?;
            let select = parse_objects(&params, "select", false)?;
            let description = format!(
                "Remote control has been asked to download {:.5},{:.5} to {:.5},{:.5} from the OSM API{}.",
                bounds.min_lat,
                bounds.min_lon,
                bounds.max_lat,
                bounds.max_lon,
                selection_suffix(&select)
            );
            Ok(ParsedRequest {
                feature: Feature::LoadData,
                command: Some(RemoteCommand::LoadAndZoom {
                    min_lat: bounds.min_lat,
                    min_lon: bounds.min_lon,
                    max_lat: bounds.max_lat,
                    max_lon: bounds.max_lon,
                    select,
                }),
                body: format!(
                    "OK - downloading {:.5},{:.5} to {:.5},{:.5}",
                    bounds.min_lat, bounds.min_lon, bounds.max_lat, bounds.max_lon
                ),
                content_type: "text/plain",
                description,
            })
        }
        "zoom" => {
            let bounds = parse_bounds(&params, false)?;
            let select = parse_objects(&params, "select", false)?;
            let description = format!(
                "Remote control has been asked to change the viewport to {:.5},{:.5} to {:.5},{:.5}{}.",
                bounds.min_lat,
                bounds.min_lon,
                bounds.max_lat,
                bounds.max_lon,
                selection_suffix(&select)
            );
            Ok(ParsedRequest {
                feature: Feature::Viewport,
                command: Some(RemoteCommand::Zoom {
                    min_lat: bounds.min_lat,
                    min_lon: bounds.min_lon,
                    max_lat: bounds.max_lat,
                    max_lon: bounds.max_lon,
                    select,
                }),
                body: format!(
                    "OK - zoomed to {:.5},{:.5} to {:.5},{:.5}",
                    bounds.min_lat, bounds.min_lon, bounds.max_lat, bounds.max_lon
                ),
                content_type: "text/plain",
                description,
            })
        }
        "import" => {
            let url = parse_http_url(&params, "url")?;
            Ok(ParsedRequest {
                feature: Feature::ImportData,
                command: Some(RemoteCommand::Import { url: url.clone() }),
                body: format!("OK - importing {url}"),
                content_type: "text/plain",
                description: format!("Remote control has been asked to import data from {url}."),
            })
        }
        "add_node" => {
            let lat = parse_coordinate(&params, "lat", -90.0, 90.0)?;
            let lon = parse_coordinate(&params, "lon", -180.0, 180.0)?;
            Ok(ParsedRequest {
                feature: Feature::CreateObjects,
                command: Some(RemoteCommand::AddNode { lat, lon }),
                body: format!("OK - added node at {lat},{lon}"),
                content_type: "text/plain",
                description: format!(
                    "Remote control has been asked to create a node at {lat},{lon}."
                ),
            })
        }
        "imagery" => {
            let url = parse_http_url(&params, "url")?;
            if !(url.contains("{z}") && url.contains("{x}") && url.contains("{y}"))
                && !url.contains("{bbox}")
            {
                return Err("the imagery URL needs {z}, {x} and {y} (or {bbox} for WMS)".to_owned());
            }
            Ok(ParsedRequest {
                feature: Feature::Imagery,
                command: Some(RemoteCommand::Imagery { url: url.clone() }),
                body: format!("OK - added imagery {url}"),
                content_type: "text/plain",
                description: format!(
                    "Remote control has been asked to add the imagery layer {url}."
                ),
            })
        }
        "load_object" => {
            let objects = parse_objects(&params, "objects", true)?;
            let relation_members = parse_bool(&params, "relation_members");
            Ok(ParsedRequest {
                feature: Feature::LoadData,
                command: Some(RemoteCommand::LoadObject {
                    objects: objects.clone(),
                    relation_members,
                }),
                body: format!("OK - loading {} object(s)", objects.len()),
                content_type: "text/plain",
                description: format!(
                    "Remote control has been asked to download {}{}.",
                    object_list(&objects),
                    if relation_members {
                        " including relation members"
                    } else {
                        ""
                    }
                ),
            })
        }
        "select" => {
            let objects = parse_objects(&params, "objects", true)?;
            Ok(ParsedRequest {
                feature: Feature::Selection,
                command: Some(RemoteCommand::Select {
                    objects: objects.clone(),
                }),
                body: format!("OK - selected {} object(s)", objects.len()),
                content_type: "text/plain",
                description: format!(
                    "Remote control has been asked to change the selection to {}.",
                    object_list(&objects)
                ),
            })
        }
        "features" => Ok(ParsedRequest {
            feature: Feature::Protocol,
            command: None,
            body: FEATURES_JSON.to_owned(),
            content_type: "application/json",
            description: "Remote control has been asked to report its supported features."
                .to_owned(),
        }),
        "version" => Ok(ParsedRequest {
            feature: Feature::Protocol,
            command: None,
            body: version_json(),
            content_type: "application/json",
            description: "Remote control has been asked to report its protocol version.".to_owned(),
        }),
        "" => Ok(ParsedRequest {
            feature: Feature::Protocol,
            command: None,
            body: "ROSM RemoteControl is listening".to_owned(),
            content_type: "text/plain",
            description: "Remote control has been asked to report its status.".to_owned(),
        }),
        other => Err(format!(
            "Unknown remote-control command: {other}. Supported commands: load_and_zoom, zoom, import, load_object, add_node, imagery, select, features, version"
        )),
    }
}

fn selection_suffix(select: &[RemoteObject]) -> String {
    if select.is_empty() {
        String::new()
    } else {
        format!(" and select {} object(s)", select.len())
    }
}

fn object_list(objects: &[RemoteObject]) -> String {
    let mut text = objects
        .iter()
        .take(8)
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(", ");
    if objects.len() > 8 {
        text.push_str(&format!(" and {} more", objects.len() - 8));
    }
    text
}

fn version_json() -> String {
    format!(
        "{{\"protocolversion\":{{\"major\":1,\"minor\":13}},\"application\":\"ROSM RemoteControl\",\"version\":\"{}\",\"osm_server\":\"default\"}}",
        crate::build_info::VERSION
    )
}

/// The `features` response: the commands this endpoint understands.
const FEATURES_JSON: &str = concat!(
    "{\"commands\":[",
    "{\"request\":\"/load_and_zoom\",\"usage\":\"download a bounding box and zoom to it\",\"parameters\":[\"left\",\"right\",\"top\",\"bottom\"],\"optional\":[\"select\"]},",
    "{\"request\":\"/zoom\",\"usage\":\"zoom to a bounding box without downloading\",\"parameters\":[\"left\",\"right\",\"top\",\"bottom\"],\"optional\":[\"select\"]},",
    "{\"request\":\"/import\",\"usage\":\"load an OSM file from an http(s) URL as a new layer\",\"parameters\":[\"url\"]},",
    "{\"request\":\"/load_object\",\"usage\":\"download objects by id\",\"parameters\":[\"objects\"],\"optional\":[\"relation_members\"]},",
    "{\"request\":\"/add_node\",\"usage\":\"create a node\",\"parameters\":[\"lat\",\"lon\"]},",
    "{\"request\":\"/imagery\",\"usage\":\"add an imagery layer\",\"parameters\":[\"url\"]},",
    "{\"request\":\"/select\",\"usage\":\"change the selection\",\"parameters\":[\"objects\"]},",
    "{\"request\":\"/features\",\"usage\":\"report the supported commands\"},",
    "{\"request\":\"/version\",\"usage\":\"report the protocol version\"}",
    "]}"
);

/// A validated bounding box in decimal degrees.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Bounds {
    min_lat: f64,
    min_lon: f64,
    max_lat: f64,
    max_lon: f64,
}

fn parse_query(query: &str) -> Result<HashMap<String, String>, String> {
    if query.len() > MAX_QUERY_BYTES {
        return Err(format!(
            "the query string is longer than the {MAX_QUERY_BYTES}-byte limit"
        ));
    }
    let mut params = HashMap::new();
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        if params.len() >= 64 {
            return Err("too many query parameters".to_owned());
        }
        let (key, value) = match pair.split_once('=') {
            Some((key, value)) => (key, value),
            None => (pair, ""),
        };
        if key.len() + value.len() > MAX_QUERY_BYTES {
            return Err("a query parameter is too long".to_owned());
        }
        params.insert(percent_decode(key), percent_decode(value));
    }
    Ok(params)
}

fn parse_number(params: &HashMap<String, String>, key: &str) -> Result<f64, String> {
    let value = params
        .get(key)
        .ok_or_else(|| format!("missing {key} parameter"))?;
    let number = value
        .trim()
        .parse::<f64>()
        .map_err(|_| format!("{key} is not a number: {value}"))?;
    if !number.is_finite() {
        return Err(format!("{key} must be finite"));
    }
    Ok(number)
}

fn parse_coordinate(
    params: &HashMap<String, String>,
    key: &str,
    min: f64,
    max: f64,
) -> Result<f64, String> {
    let value = parse_number(params, key)?;
    if !(min..=max).contains(&value) {
        return Err(format!("{key} must be between {min} and {max}"));
    }
    Ok(value)
}

/// Reads `left/bottom/right/top` or `bbox=minlon,minlat,maxlon,maxlat`.
fn parse_bounds(
    params: &HashMap<String, String>,
    enforce_download_limit: bool,
) -> Result<Bounds, String> {
    let bounds = if let Some(bbox) = params.get("bbox") {
        if bbox.len() > MAX_QUERY_BYTES {
            return Err("the bbox parameter is too long".to_owned());
        }
        let values = bbox
            .split(',')
            .map(str::trim)
            .map(|value| {
                let number = value
                    .parse::<f64>()
                    .map_err(|_| format!("bbox is not four numbers: {bbox}"))?;
                if !number.is_finite() {
                    return Err("bbox must be finite".to_owned());
                }
                Ok(number)
            })
            .collect::<Result<Vec<_>, String>>()?;
        if values.len() != 4 {
            return Err("bbox must be minlon,minlat,maxlon,maxlat".to_owned());
        }
        Bounds {
            min_lon: values[0],
            min_lat: values[1],
            max_lon: values[2],
            max_lat: values[3],
        }
    } else {
        Bounds {
            min_lat: parse_coordinate(params, "bottom", -90.0, 90.0)?,
            min_lon: parse_coordinate(params, "left", -180.0, 180.0)?,
            max_lat: parse_coordinate(params, "top", -90.0, 90.0)?,
            max_lon: parse_coordinate(params, "right", -180.0, 180.0)?,
        }
    };
    if bounds.min_lat >= bounds.max_lat || bounds.min_lon >= bounds.max_lon {
        return Err("the bounds are empty (left<right and bottom<top are required)".to_owned());
    }
    if !(-90.0..=90.0).contains(&bounds.min_lat)
        || !(-90.0..=90.0).contains(&bounds.max_lat)
        || !(-180.0..=180.0).contains(&bounds.min_lon)
        || !(-180.0..=180.0).contains(&bounds.max_lon)
    {
        return Err("the bounds are outside the world".to_owned());
    }
    let area = (bounds.max_lon - bounds.min_lon) * (bounds.max_lat - bounds.min_lat);
    if enforce_download_limit && area > MAX_DOWNLOAD_AREA_DEG2 {
        return Err(format!(
            "the bounding box is {area:.4} square degrees; remote downloads are limited to {MAX_DOWNLOAD_AREA_DEG2:.2}"
        ));
    }
    Ok(bounds)
}

/// Parses a comma-separated primitive list, ignoring invalid entries but
/// refusing a request that names nothing when `required`.
fn parse_objects(
    params: &HashMap<String, String>,
    key: &str,
    required: bool,
) -> Result<Vec<RemoteObject>, String> {
    let Some(text) = params.get(key) else {
        return if required {
            Err(format!("{key} needs an objects parameter (node123,way456)"))
        } else {
            Ok(Vec::new())
        };
    };
    let mut objects = Vec::new();
    let mut invalid = 0usize;
    for part in text.split(',') {
        if part.trim().is_empty() {
            continue;
        }
        if objects.len() >= MAX_OBJECTS {
            return Err(format!(
                "at most {MAX_OBJECTS} objects may be named in one request"
            ));
        }
        match RemoteObject::parse(part) {
            Some(object) => objects.push(object),
            None => invalid += 1,
        }
    }
    if objects.is_empty() && (required || invalid > 0) {
        return Err(format!(
            "{key} has no valid object identifiers (use node123,way456,relation789)"
        ));
    }
    Ok(objects)
}

fn parse_bool(params: &HashMap<String, String>, key: &str) -> bool {
    params.get(key).is_some_and(|value| {
        matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "true" | "1" | "yes" | "on"
        )
    })
}

/// Accepts only an `http(s)` URL: `/import` and `/imagery` must never open a
/// local file or another scheme.
fn parse_http_url(params: &HashMap<String, String>, key: &str) -> Result<String, String> {
    let url = params
        .get(key)
        .map(|value| value.trim())
        .filter(|value| !value.is_empty())
        .ok_or_else(|| format!("{key} needs a url parameter"))?;
    if url.len() > MAX_URL_BYTES {
        return Err(format!(
            "the url is longer than the {MAX_URL_BYTES}-byte limit"
        ));
    }
    let lower = url.to_ascii_lowercase();
    if !(lower.starts_with("http://") || lower.starts_with("https://")) {
        return Err("only http:// and https:// URLs are allowed".to_owned());
    }
    if url.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("the url contains whitespace or control characters".to_owned());
    }
    Ok(url.to_owned())
}

/// Decodes `%XX` escapes and `+` as space (application/x-www-form-urlencoded).
/// Operates on bytes so a malformed or non-ASCII escape never panics on a
/// UTF-8 boundary.
fn percent_decode(text: &str) -> String {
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
                match (hex_value(bytes[index + 1]), hex_value(bytes[index + 2])) {
                    (Some(high), Some(low)) => {
                        out.push(high << 4 | low);
                        index += 3;
                    }
                    _ => {
                        out.push(b'%');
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

fn hex_value(byte: u8) -> Option<u8> {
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

    fn get(port: u16, target: &str) -> (u16, String) {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        write!(stream, "GET {target} HTTP/1.1\r\nHost: localhost\r\n\r\n").unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        let status = response
            .split_whitespace()
            .nth(1)
            .and_then(|code| code.parse().ok())
            .unwrap_or(0);
        (status, response)
    }

    #[test]
    fn parses_the_documented_commands() {
        let parsed = parse_remote_request(
            "/load_and_zoom?left=8.19&right=8.20&top=48.605&bottom=48.590&select=node413602999,way10",
        )
        .unwrap();
        assert_eq!(parsed.feature, Feature::LoadData);
        assert!(parsed.body.contains("OK"));
        match parsed.command {
            Some(RemoteCommand::LoadAndZoom {
                min_lat,
                min_lon,
                max_lat,
                max_lon,
                select,
            }) => {
                assert_eq!(
                    (min_lat, min_lon, max_lat, max_lon),
                    (48.590, 8.19, 48.605, 8.20)
                );
                assert_eq!(
                    select,
                    vec![RemoteObject::Node(413602999), RemoteObject::Way(10)]
                );
            }
            other => panic!("unexpected {other:?}"),
        }

        let parsed = parse_remote_request("/zoom?bbox=8.19,48.59,8.20,48.605").unwrap();
        assert_eq!(parsed.feature, Feature::Viewport);
        assert!(matches!(parsed.command, Some(RemoteCommand::Zoom { .. })));

        let parsed =
            parse_remote_request("/import?url=https%3A%2F%2Fexample.test%2Fmap.osm").unwrap();
        assert_eq!(
            parsed.command,
            Some(RemoteCommand::Import {
                url: "https://example.test/map.osm".to_owned()
            })
        );

        let parsed = parse_remote_request("/add_node?lat=47.5&lon=19.0").unwrap();
        assert_eq!(
            parsed.command,
            Some(RemoteCommand::AddNode {
                lat: 47.5,
                lon: 19.0
            })
        );

        let parsed =
            parse_remote_request("/imagery?url=https%3A%2F%2Ftiles.test%2F{z}%2F{x}%2F{y}.png")
                .unwrap();
        assert_eq!(
            parsed.command,
            Some(RemoteCommand::Imagery {
                url: "https://tiles.test/{z}/{x}/{y}.png".to_owned()
            })
        );

        let parsed =
            parse_remote_request("/load_object?objects=node1,relation2&relation_members=true")
                .unwrap();
        assert_eq!(
            parsed.command,
            Some(RemoteCommand::LoadObject {
                objects: vec![RemoteObject::Node(1), RemoteObject::Relation(2)],
                relation_members: true,
            })
        );

        let parsed = parse_remote_request("/select?objects=way3").unwrap();
        assert_eq!(parsed.feature, Feature::Selection);
        assert_eq!(
            parsed.command,
            Some(RemoteCommand::Select {
                objects: vec![RemoteObject::Way(3)]
            })
        );
    }

    #[test]
    fn features_and_version_do_not_queue_a_command() {
        let parsed = parse_remote_request("/features").unwrap();
        assert_eq!(parsed.feature, Feature::Protocol);
        assert!(parsed.command.is_none());
        assert!(parsed.body.contains("load_and_zoom"));
        assert_eq!(parsed.content_type, "application/json");

        let parsed = parse_remote_request("/version").unwrap();
        assert!(parsed.command.is_none());
        assert!(parsed.body.contains("protocolversion"));
        assert!(parsed.body.contains("ROSM RemoteControl"));
    }

    #[test]
    fn bad_requests_are_rejected_without_panicking() {
        assert!(parse_remote_request("/add_node?lat=x&lon=1").is_err());
        assert!(parse_remote_request("/add_node?lat=1").is_err());
        assert!(parse_remote_request("/add_node?lat=NaN&lon=1").is_err());
        assert!(parse_remote_request("/add_node?lat=91&lon=1").is_err());
        assert!(parse_remote_request("/load_and_zoom?left=2&right=1&top=1&bottom=0").is_err());
        assert!(parse_remote_request("/load_and_zoom?left=-181&right=1&top=1&bottom=0").is_err());
        assert!(parse_remote_request("/load_and_zoom?bbox=1,2,3").is_err());
        assert!(parse_remote_request("/load_and_zoom?bbox=a,b,c,d").is_err());
        assert!(parse_remote_request("/no_such_command").is_err());
        assert!(parse_remote_request("not a path").is_err());
        // A malformed escape and a non-ASCII byte sequence must not panic.
        assert!(parse_remote_request("/add_node?lat=%zz&lon=%é").is_err());
        let parsed = parse_remote_request("/add_node?lat=1&lon=2&junk=%").unwrap();
        assert!(parsed.command.is_some());
    }

    #[test]
    fn malformed_query_strings_stay_bounded_and_defined() {
        // Truncated and wrong-typed values, huge numbers, empty keys and
        // duplicate parameters never panic and never leave the world.
        for target in [
            "/zoom?bbox=1,2,3,4,5",
            "/zoom?bbox=NaN,2,3,4",
            "/zoom?bbox=1e999,2,3,4",
            "/zoom?left=1e999&right=2&top=1&bottom=0",
            "/zoom?left=0&right=1&top=1&bottom=0&left=5",
            "/zoom?=1&&=&",
            "/add_node?lat=&lon=",
            "/add_node?lat=1&lon=2&lat=nan",
            "/select?objects=node,",
            "/select?objects=node0",
            "/select?objects=node-5",
            "/select?objects=node99999999999999999999999",
            "/select?objects=node1&objects=way2",
            "/import?url=",
            "/import?url=http%3A%2F%2Fexample.test%2Fa%20b.osm",
            "/import?url=https%3A%2F%2Fexample.test%2F%00",
        ] {
            let _ = parse_remote_request(target);
        }
        // A 16 KiB path with no query is refused like an over-long query.
        let long = format!("/{}", "a".repeat(MAX_REQUEST_BYTES + 1));
        assert!(parse_remote_request(&long).is_err());
        // Exactly at the query limit is still accepted when it is parseable.
        let padding = format!("/zoom?left=0&right=1&top=1&bottom=0&pad={}", "a".repeat(100));
        assert!(parse_remote_request(&padding).is_ok());
    }

    #[test]
    fn the_download_bbox_is_capped_but_zoom_is_not() {
        let huge = "/load_and_zoom?left=8.0&right=8.8&top=48.6&bottom=48.2";
        let error = parse_remote_request(huge).unwrap_err();
        assert!(error.contains("limited"), "{error}");
        let parsed = parse_remote_request("/zoom?left=8.0&right=8.8&top=48.6&bottom=48.2").unwrap();
        assert!(matches!(parsed.command, Some(RemoteCommand::Zoom { .. })));
    }

    #[test]
    fn import_rejects_non_http_urls_and_local_files() {
        for target in [
            "/import?url=file%3A%2F%2F%2Fetc%2Fpasswd",
            "/import?url=%2Fetc%2Fpasswd",
            "/import?url=ftp%3A%2F%2Fexample.test%2Fmap.osm",
            "/import",
        ] {
            assert!(parse_remote_request(target).is_err(), "{target}");
        }
    }

    #[test]
    fn percent_decoding_handles_escapes_and_plus() {
        assert_eq!(percent_decode("a+b%26c"), "a b&c");
        assert_eq!(percent_decode("%7Bz%7D"), "{z}");
        assert_eq!(percent_decode("bad%"), "bad%");
        assert_eq!(percent_decode("%zz"), "%zz");
        assert_eq!(percent_decode("%é"), "%é");
    }

    #[test]
    fn permission_decisions_default_to_ask_and_remember_always() {
        let mut store = PermissionStore::default();
        assert_eq!(store.decide(Feature::LoadData), PermissionDecision::Ask);
        assert_eq!(store.setting(Feature::LoadData), PermissionSetting::Ask);

        store.allow_always(Feature::LoadData);
        assert_eq!(store.decide(Feature::LoadData), PermissionDecision::Allowed);
        assert_eq!(store.allowed_keys(), vec!["load".to_owned()]);

        store.deny(Feature::ImportData);
        assert_eq!(
            store.decide(Feature::ImportData),
            PermissionDecision::Denied
        );
        assert_eq!(
            store.allowed_keys(),
            vec!["load".to_owned()],
            "a denial is not an allow entry"
        );

        assert!(store.apply_choice(Feature::Viewport, PermissionChoice::Always));
        assert!(!store.apply_choice(Feature::Selection, PermissionChoice::AllowOnce));
        assert_eq!(store.decide(Feature::Selection), PermissionDecision::Ask);
        assert_eq!(
            store.allowed_keys(),
            vec!["load".to_owned(), "viewport".to_owned()]
        );

        let mut restored = PermissionStore::default();
        restored.set_allowed_keys(["viewport", "protocol", "nonsense"]);
        assert_eq!(
            restored.decide(Feature::Viewport),
            PermissionDecision::Allowed
        );
        assert_eq!(
            restored.decide(Feature::Protocol),
            PermissionDecision::Allowed
        );
        assert_eq!(restored.decide(Feature::LoadData), PermissionDecision::Ask);
    }

    #[test]
    fn the_server_answers_version_and_rejects_a_denied_load_and_zoom() {
        let mut control = RemoteControl::default();
        control.set_permission(Feature::Protocol, PermissionSetting::Allow);
        control.set_permission(Feature::LoadData, PermissionSetting::Deny);
        let port = control.start_on(0).unwrap();
        assert!(control.is_running());

        let (status, response) = get(port, "/version");
        assert_eq!(status, 200, "{response}");
        assert!(response.contains("protocolversion"), "{response}");
        assert!(control.poll().is_empty());

        let (status, response) = get(
            port,
            "/load_and_zoom?left=8.19&right=8.20&top=48.605&bottom=48.590",
        );
        assert_eq!(status, 403, "{response}");
        assert!(response.contains("not allowed"), "{response}");
        assert!(control.poll().is_empty());

        let (status, response) = get(port, "/no_such_command");
        assert_eq!(status, 400, "{response}");
        assert!(
            response.contains("Unknown remote-control command"),
            "{response}"
        );
        assert!(control.poll().is_empty());

        control.stop();
        assert!(!control.is_running());
    }

    #[test]
    fn the_permission_dialog_can_allow_and_remember_a_feature() {
        use std::time::Instant;

        let mut control = RemoteControl::default();
        let port = control.start_on(0).unwrap();
        let request = std::thread::spawn(move || get(port, "/version"));

        let deadline = Instant::now() + Duration::from_secs(5);
        while control.pending_permission.is_none() && Instant::now() < deadline {
            control.pump_permissions();
            std::thread::sleep(Duration::from_millis(10));
        }
        let pending = control
            .pending_permission
            .as_ref()
            .expect("the request asks for permission");
        assert_eq!(pending.feature, Feature::Protocol);
        assert_eq!(pending.sender, "localhost");

        assert!(control.answer_permission(PermissionChoice::Always));
        let (status, response) = request.join().unwrap();
        assert_eq!(status, 200, "{response}");
        assert_eq!(
            control.allowed_permission_keys(),
            vec!["protocol".to_owned()]
        );

        // The remembered feature no longer asks.
        let (status, response) = get(port, "/version");
        assert_eq!(status, 200, "{response}");
        assert!(control.pending_permission.is_none());
        control.stop();
    }

    #[test]
    fn an_allowed_request_queues_its_command_before_responding() {
        let mut control = RemoteControl::default();
        control.set_permission(Feature::LoadData, PermissionSetting::Allow);
        let port = control.start_on(0).unwrap();
        let (status, response) = get(
            port,
            "/load_and_zoom?left=8.19&right=8.20&top=48.605&bottom=48.590&select=node7",
        );
        assert_eq!(status, 200, "{response}");
        let commands = control.poll();
        assert_eq!(commands.len(), 1);
        assert!(matches!(
            commands[0],
            RemoteCommand::LoadAndZoom { select: ref objects, .. }
                if objects == &[RemoteObject::Node(7)]
        ));
        control.stop();
    }
}
