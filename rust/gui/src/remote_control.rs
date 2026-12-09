//! JOSM's remote-control HTTP endpoint.
//!
//! A tiny localhost HTTP listener accepts the documented remote-control
//! commands (`load_and_zoom`, `zoom`, `add_node`, `imagery`, `load_object`,
//! `features`, `version`) and queues them for the UI thread, which applies
//! them to the map and the editor. It is deliberately small and has no
//! dependencies: one thread accepting connections, a channel to the app, and
//! the request parser below. Like JOSM's `RemoteControlHttpServer` it only
//! listens on the loopback interface.

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;

/// One parsed remote-control command.
#[derive(Clone, Debug, PartialEq)]
pub enum RemoteCommand {
    /// Frame a bounding box (and optionally select objects). `load_and_zoom`
    /// would also download the area; we have no data source here, so it just
    /// moves the viewport like `zoom`.
    Zoom {
        min_lat: f64,
        min_lon: f64,
        max_lat: f64,
        max_lon: f64,
        select: Vec<RemoteObject>,
    },
    /// Create a node and select it.
    AddNode { lat: f64, lon: f64 },
    /// Add an imagery layer.
    Imagery { url: String },
    /// Select objects, framing them when they exist.
    LoadObject { objects: Vec<RemoteObject> },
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
        let (kind, id) = text.split_at(text.find(|c: char| c.is_ascii_digit())?);
        let id: i64 = id.parse().ok()?;
        match kind {
            "node" | "n" => Some(Self::Node(id)),
            "way" | "w" => Some(Self::Way(id)),
            "relation" | "r" => Some(Self::Relation(id)),
            _ => None,
        }
    }

    fn parse_list(text: &str) -> Vec<Self> {
        text.split(',')
            .filter_map(Self::parse)
            .collect()
    }
}

/// The listener and the queue of commands it received.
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
    running: Option<Running>,
    sender: Sender<RemoteCommand>,
    receiver: Receiver<RemoteCommand>,
}

struct Running {
    port: u16,
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl Default for RemoteControl {
    fn default() -> Self {
        let (sender, receiver) = channel();
        Self {
            enabled: false,
            auto_start: false,
            port: 8111,
            dialog: false,
            port_input: "8111".to_owned(),
            status: "Remote control is off".to_owned(),
            running: None,
            sender,
            receiver,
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
        let handle = std::thread::spawn(move || {
            while !thread_stop.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => handle_connection(stream, &sender),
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

    /// Stops the listener.
    pub fn stop(&mut self) {
        if let Some(mut running) = self.running.take() {
            running.stop.store(true, Ordering::SeqCst);
            if let Some(handle) = running.handle.take() {
                let _ = handle.join();
            }
        }
        self.enabled = false;
        self.status = "Remote control is off".to_owned();
    }

    /// Takes the commands received since the last poll.
    pub fn poll(&self) -> Vec<RemoteCommand> {
        self.receiver.try_iter().collect()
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

/// Serves one HTTP connection and queues its command.
fn handle_connection(mut stream: TcpStream, sender: &Sender<RemoteCommand>) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
    let mut request = String::new();
    {
        let mut reader = BufReader::new(&stream);
        let mut line = String::new();
        // Only the request line and the headers matter; the body is ignored.
        for _ in 0..64 {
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
    }
    let (status, body) = match process_request(&request, sender) {
        Ok(body) => (200, body),
        Err(error) => (400, error),
    };
    let reason = if status == 200 { "OK" } else { "Bad Request" };
    let response = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: text/html; charset=UTF-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes());
    let _ = stream.flush();
}

/// Parses and dispatches one HTTP request text, returning the response body.
fn process_request(request: &str, sender: &Sender<RemoteCommand>) -> Result<String, String> {
    let line = request.lines().next().unwrap_or("");
    let mut parts = line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let target = parts.next().unwrap_or("");
    if method != "GET" {
        return Err("Only GET requests are supported".to_owned());
    }
    let (command, response) = parse_remote_request(target)?;
    if let Some(command) = command {
        sender
            .send(command)
            .map_err(|_| "The editor is not running".to_owned())?;
    }
    Ok(html(&response))
}

fn html(message: &str) -> String {
    format!(
        "<!DOCTYPE html><html><head><meta charset=\"UTF-8\"><title>ROSM RemoteControl</title></head><body>{message}</body></html>"
    )
}

/// Parses a request target like `/add_node?lat=1&lon=2`.
///
/// Returns the queued command (for `features` and `version` none) and the
/// human-readable response text.
pub fn parse_remote_request(target: &str) -> Result<(Option<RemoteCommand>, String), String> {
    let target = target.trim();
    if !target.starts_with('/') {
        return Err(format!("Not a remote-control path: {target}"));
    }
    let (path, query) = match target.split_once('?') {
        Some((path, query)) => (path, query),
        None => (target, ""),
    };
    let params = parse_query(query);
    let command = path.trim_start_matches('/');
    match command {
        "load_and_zoom" | "zoom" => {
            let (min_lat, min_lon, max_lat, max_lon) = parse_bounds(&params)?;
            let select = params
                .get("select")
                .map(|value| RemoteObject::parse_list(value))
                .unwrap_or_default();
            Ok((
                Some(RemoteCommand::Zoom {
                    min_lat,
                    min_lon,
                    max_lat,
                    max_lon,
                    select,
                }),
                format!("OK - zoomed to {min_lat},{min_lon},{max_lat},{max_lon}"),
            ))
        }
        "add_node" => {
            let lat = parse_number(&params, "lat")?;
            let lon = parse_number(&params, "lon")?;
            Ok((
                Some(RemoteCommand::AddNode { lat, lon }),
                format!("OK - added node at {lat},{lon}"),
            ))
        }
        "imagery" => {
            let url = params
                .get("url")
                .filter(|url| !url.trim().is_empty())
                .ok_or_else(|| "imagery needs a url parameter".to_owned())?;
            Ok((
                Some(RemoteCommand::Imagery { url: url.clone() }),
                format!("OK - added imagery {url}"),
            ))
        }
        "load_object" => {
            let objects = params
                .get("objects")
                .map(|value| RemoteObject::parse_list(value))
                .unwrap_or_default();
            if objects.is_empty() {
                return Err("load_object needs an objects parameter (node123,way456)".to_owned());
            }
            Ok((
                Some(RemoteCommand::LoadObject { objects }),
                "OK - loaded objects".to_owned(),
            ))
        }
        "select" => {
            let objects = params
                .get("objects")
                .map(|value| RemoteObject::parse_list(value))
                .unwrap_or_default();
            if objects.is_empty() {
                return Err("select needs an objects parameter".to_owned());
            }
            Ok((
                Some(RemoteCommand::Select { objects }),
                "OK - selected objects".to_owned(),
            ))
        }
        "features" => Ok((None, FEATURES.to_owned())),
        "version" => Ok((
            None,
            "{\"protocolversion\":{\"major\":1,\"minor\":1},\"application\":\"ROSM RemoteControl\"}"
                .to_owned(),
        )),
        "" => Ok((None, "ROSM RemoteControl is listening".to_owned())),
        other => Err(format!("Unknown remote-control command: {other}")),
    }
}

/// The `features` response: the commands this endpoint understands.
const FEATURES: &str = "Supported remote-control commands: \
/load_and_zoom?left=..&right=..&top=..&bottom=..[&select=node1,way2], \
/zoom?bbox=minlon,minlat,maxlon,maxlat, /add_node?lat=..&lon=.., \
/imagery?url={z}/{x}/{y}.png, /load_object?objects=node1,way2, \
/select?objects=node1,way2, /features, /version";

fn parse_query(query: &str) -> std::collections::HashMap<String, String> {
    let mut params = std::collections::HashMap::new();
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (key, value) = match pair.split_once('=') {
            Some((key, value)) => (key, value),
            None => (pair, ""),
        };
        params.insert(percent_decode(key), percent_decode(value));
    }
    params
}

fn parse_number(
    params: &std::collections::HashMap<String, String>,
    key: &str,
) -> Result<f64, String> {
    let value = params
        .get(key)
        .ok_or_else(|| format!("missing {key} parameter"))?;
    value
        .parse::<f64>()
        .map_err(|_| format!("{key} is not a number: {value}"))
}

fn parse_bounds(
    params: &std::collections::HashMap<String, String>,
) -> Result<(f64, f64, f64, f64), String> {
    // Either left/bottom/right/top or bbox=minlon,minlat,maxlon,maxlat.
    let (min_lon, min_lat, max_lon, max_lat) = if let Some(bbox) = params.get("bbox") {
        let values: Vec<f64> = bbox
            .split(',')
            .filter_map(|value| value.trim().parse().ok())
            .collect();
        if values.len() != 4 {
            return Err("bbox must be minlon,minlat,maxlon,maxlat".to_owned());
        }
        (values[0], values[1], values[2], values[3])
    } else {
        (
            parse_number(params, "left")?,
            parse_number(params, "bottom")?,
            parse_number(params, "right")?,
            parse_number(params, "top")?,
        )
    };
    if !(min_lat.is_finite() && min_lon.is_finite() && max_lat.is_finite() && max_lon.is_finite())
    {
        return Err("the bounds are not finite".to_owned());
    }
    if min_lat >= max_lat || min_lon >= max_lon {
        return Err("the bounds are empty (left<right and bottom<top are required)".to_owned());
    }
    if !(-90.0..=90.0).contains(&min_lat)
        || !(-90.0..=90.0).contains(&max_lat)
        || !(-180.0..=180.0).contains(&min_lon)
        || !(-180.0..=180.0).contains(&max_lon)
    {
        return Err("the bounds are outside the world".to_owned());
    }
    Ok((min_lat, min_lon, max_lat, max_lon))
}

/// Decodes `%XX` escapes and `+` as space (application/x-www-form-urlencoded).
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
                let hex = &text[index + 1..index + 3];
                match u8::from_str_radix(hex, 16) {
                    Ok(byte) => {
                        out.push(byte);
                        index += 3;
                    }
                    Err(_) => {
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read as _;

    #[test]
    fn parses_the_documented_commands() {
        let (command, message) = parse_remote_request(
            "/load_and_zoom?left=8.19&right=8.20&top=48.605&bottom=48.590&select=node413602999,way10",
        )
        .unwrap();
        assert!(message.contains("OK"));
        match command {
            Some(RemoteCommand::Zoom {
                min_lat,
                min_lon,
                max_lat,
                max_lon,
                select,
            }) => {
                assert_eq!((min_lat, min_lon, max_lat, max_lon), (48.590, 8.19, 48.605, 8.20));
                assert_eq!(select, vec![RemoteObject::Node(413602999), RemoteObject::Way(10)]);
            }
            other => panic!("unexpected {other:?}"),
        }

        let (command, _) = parse_remote_request("/zoom?bbox=8.19,48.59,8.20,48.605").unwrap();
        assert!(matches!(command, Some(RemoteCommand::Zoom { .. })));

        let (command, _) = parse_remote_request("/add_node?lat=47.5&lon=19.0").unwrap();
        assert_eq!(command, Some(RemoteCommand::AddNode { lat: 47.5, lon: 19.0 }));

        let (command, _) = parse_remote_request("/imagery?url=https%3A%2F%2Ftiles.test%2F{z}%2F{x}%2F{y}.png").unwrap();
        assert_eq!(
            command,
            Some(RemoteCommand::Imagery {
                url: "https://tiles.test/{z}/{x}/{y}.png".to_owned()
            })
        );

        let (command, _) = parse_remote_request("/load_object?objects=node1,relation2").unwrap();
        assert_eq!(
            command,
            Some(RemoteCommand::LoadObject {
                objects: vec![RemoteObject::Node(1), RemoteObject::Relation(2)]
            })
        );

        let (command, _) = parse_remote_request("/select?objects=way3").unwrap();
        assert_eq!(
            command,
            Some(RemoteCommand::Select {
                objects: vec![RemoteObject::Way(3)]
            })
        );
    }

    #[test]
    fn features_and_version_do_not_queue_a_command() {
        let (command, message) = parse_remote_request("/features").unwrap();
        assert!(command.is_none());
        assert!(message.contains("load_and_zoom"));
        let (command, message) = parse_remote_request("/version").unwrap();
        assert!(command.is_none());
        assert!(message.contains("protocolversion"));
    }

    #[test]
    fn bad_requests_are_rejected() {
        assert!(parse_remote_request("/add_node?lat=x&lon=1").is_err());
        assert!(parse_remote_request("/add_node?lat=1").is_err());
        assert!(parse_remote_request("/load_and_zoom?left=2&right=1&top=1&bottom=0").is_err());
        assert!(parse_remote_request("/load_and_zoom?left=-181&right=1&top=1&bottom=0").is_err());
        assert!(parse_remote_request("/no_such_command").is_err());
        assert!(parse_remote_request("not a path").is_err());
    }

    #[test]
    fn percent_decoding_handles_escapes_and_plus() {
        assert_eq!(percent_decode("a+b%26c"), "a b&c");
        assert_eq!(percent_decode("%7Bz%7D"), "{z}");
        assert_eq!(percent_decode("bad%"), "bad%");
    }

    #[test]
    fn the_listener_queues_a_command_and_answers_http() {
        let mut control = RemoteControl::default();
        let port = control.start_on(0).unwrap();
        assert!(control.is_running());
        let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        stream
            .write_all(b"GET /add_node?lat=1.5&lon=2.5 HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        assert!(response.starts_with("HTTP/1.1 200 OK"), "{response}");
        assert!(response.contains("OK - added node at 1.5,2.5"));
        // The handling thread queues before it writes the response.
        let commands = control.poll();
        assert_eq!(commands, vec![RemoteCommand::AddNode { lat: 1.5, lon: 2.5 }]);
        assert!(control.poll().is_empty(), "the queue is drained");

        let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        stream
            .write_all(b"GET /no_such_command HTTP/1.1\r\n\r\n")
            .unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        assert!(response.starts_with("HTTP/1.1 400 Bad Request"), "{response}");
        assert!(control.poll().is_empty());
        control.stop();
        assert!(!control.is_running());
    }
}
