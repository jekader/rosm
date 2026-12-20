//! Best-effort native file chooser.
//!
//! The GUI's own selector is `egui-file-dialog`, which runs everywhere but
//! looks different from the desktop. On Linux the preferred native dialog is
//! the XDG desktop portal (`org.freedesktop.portal.FileChooser` over D-Bus),
//! which is what sandboxed apps and modern desktops use. The portal is spoken
//! through the `gdbus` command-line helper because the GUI crate carries no
//! D-Bus dependency; when `gdbus`, the session bus or the portal is missing
//! the common helper dialogs (`zenity`, `kdialog`, `qarma`, `yad`) are tried,
//! and the in-app dialog is the fallback when none is installed (or when the
//! spawn fails). `ROSM_SYSTEM_FILE_DIALOG=0|off|false` forces the in-app
//! dialog.
//!
//! System choosers are opt-in: only the interactive GUI passes
//! `interactive = true`, so scripted, headless, agent and test runs can never
//! spawn a visible dialog by accident. At most one dialog runs at a time, and
//! the helper processes are killed (and an unanswered request closed) when the
//! dialog ends, times out or the call unwinds.
//!
//! The helpers (and the portal) are ordinary processes: the dialog blocks the
//! caller until the user picks or cancels, exactly like a modal file chooser.

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// What the file chooser is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PickerKind {
    Open,
    Save,
}

/// What a native chooser attempt produced.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PickOutcome {
    /// The user picked a path.
    Picked(PathBuf),
    /// The user closed the native dialog, or it aborted or timed out after it
    /// had been shown. The action is over: the caller keeps its state and must
    /// not open a second selector on top.
    Cancelled,
    /// No native chooser was shown (no portal, no helper, spawn failure): the
    /// caller may open the in-app dialog.
    Unavailable,
}

/// The native helpers in preference order, with the command-line style each
/// one speaks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Helper {
    /// zenity and qarma share the `--file-selection` interface.
    Zenity,
    Kdialog,
    Yad,
}

const HELPERS: [(&str, Helper); 4] = [
    ("zenity", Helper::Zenity),
    ("qarma", Helper::Zenity),
    ("kdialog", Helper::Kdialog),
    ("yad", Helper::Yad),
];

impl Helper {
    fn program(self) -> &'static str {
        match self {
            Self::Zenity => "zenity",
            Self::Kdialog => "kdialog",
            Self::Yad => "yad",
        }
    }
}

/// Which chooser `pick` should use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Backend {
    /// The XDG desktop portal over D-Bus (`gdbus`).
    Portal,
    /// One of the legacy helper programs.
    Helper(Helper),
    /// The in-app `egui-file-dialog`.
    InApp,
}

fn disabled_by_env(value: Option<&str>) -> bool {
    matches!(
        value.map(str::trim).map(str::to_ascii_lowercase).as_deref(),
        Some("0" | "off" | "false" | "no")
    )
}

/// Whether a system chooser may run at all.
///
/// `interactive` is the caller's promise that a real user just clicked Open or
/// Save in a visible window. Scripted, headless, agent and test paths pass
/// `false`, so no native process is launched no matter what is installed. The
/// environment override still disables the system dialog in an interactive
/// run.
pub fn system_dialog_allowed(env_override: Option<&str>, interactive: bool) -> bool {
    interactive && !disabled_by_env(env_override)
}

/// Picks the first installed helper. `installed` is injected so the choice is
/// testable without touching `PATH`.
fn choose_helper(
    env_override: Option<&str>,
    mut installed: impl FnMut(&str) -> bool,
) -> Option<Helper> {
    if disabled_by_env(env_override) {
        return None;
    }
    HELPERS
        .iter()
        .find(|(program, _)| installed(program))
        .map(|(_, helper)| *helper)
}

/// The backend for this attempt: the portal when it is available, else the
/// first installed helper, else the in-app dialog. The environment override
/// still disables every native chooser.
fn choose_backend(
    env_override: Option<&str>,
    interactive: bool,
    portal_available: bool,
    installed: impl FnMut(&str) -> bool,
) -> Backend {
    if !system_dialog_allowed(env_override, interactive) {
        return Backend::InApp;
    }
    if portal_available {
        return Backend::Portal;
    }
    match choose_helper(env_override, installed) {
        Some(helper) => Backend::Helper(helper),
        None => Backend::InApp,
    }
}

fn installed_on_path(program: &str) -> bool {
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path).any(|dir| dir.join(program).is_file())
}

/// Prints the file-chooser decision for this environment without opening
/// anything (`--file-dialog-probe`): the portal and helper probes only run
/// `gdbus introspect` and a `PATH` check, never a dialog.
pub fn print_probe() {
    let env_override = std::env::var("ROSM_SYSTEM_FILE_DIALOG").ok();
    let disabled = disabled_by_env(env_override.as_deref());
    let portal = portal_available();
    println!(
        "system file dialog: {}",
        if disabled {
            "disabled by ROSM_SYSTEM_FILE_DIALOG"
        } else {
            "enabled (interactive runs only)"
        }
    );
    println!(
        "XDG portal: {}",
        if portal {
            "available (org.freedesktop.portal.FileChooser)"
        } else {
            "unavailable (no gdbus, no session bus or no FileChooser interface)"
        }
    );
    for (program, _) in HELPERS {
        println!(
            "helper {program}: {}",
            if installed_on_path(program) {
                "installed"
            } else {
                "missing"
            }
        );
    }
    let backend = choose_backend(env_override.as_deref(), true, portal, installed_on_path);
    println!(
        "interactive backend: {}",
        match backend {
            Backend::Portal => "XDG portal",
            Backend::Helper(helper) => helper.program(),
            Backend::InApp => "in-app selector",
        }
    );
}

/// The command that shows `helper`'s chooser for `kind`.
fn helper_command(
    helper: Helper,
    kind: PickerKind,
    start: Option<&Path>,
    title: &str,
) -> Command {
    let mut command = Command::new(helper.program());
    // kdialog wants its global options before the dialog verb.
    if helper == Helper::Kdialog {
        command.arg("--title").arg(title);
    }
    match (helper, kind) {
        (Helper::Zenity, PickerKind::Open) => {
            command.arg("--file-selection");
        }
        (Helper::Zenity, PickerKind::Save) => {
            command.arg("--file-selection").arg("--save").arg("--confirm-overwrite");
        }
        (Helper::Kdialog, PickerKind::Open) => {
            command.arg("--getopenfilename");
        }
        (Helper::Kdialog, PickerKind::Save) => {
            command.arg("--getsavefilename");
        }
        (Helper::Yad, PickerKind::Open) => {
            command.arg("--file");
        }
        (Helper::Yad, PickerKind::Save) => {
            command.arg("--file").arg("--save");
        }
    }
    if helper != Helper::Kdialog {
        command.arg("--title").arg(title);
    }
    if let Some(start) = start {
        match helper {
            Helper::Zenity => {
                // A trailing separator starts the dialog inside the folder.
                let mut directory = start.to_path_buf();
                if directory.is_dir() && !directory.to_string_lossy().ends_with('/') {
                    directory = PathBuf::from(format!("{}/", directory.display()));
                }
                command.arg("--filename").arg(directory);
            }
            Helper::Kdialog | Helper::Yad => {
                command.arg(start);
            }
        }
    }
    command
}

/// Tries the native chooser once and falls back to
/// [`PickOutcome::Unavailable`].
///
/// `interactive` must be true only for a real user action in the visible GUI;
/// every other caller (scripts, screenshots, tests, agent transports) gets
/// [`PickOutcome::Unavailable`] without launching anything.
pub fn pick(
    kind: PickerKind,
    start: Option<&Path>,
    title: &str,
    interactive: bool,
) -> PickOutcome {
    let env_override = std::env::var("ROSM_SYSTEM_FILE_DIALOG").ok();
    if !system_dialog_allowed(env_override.as_deref(), interactive) {
        return PickOutcome::Unavailable;
    }
    let Some(_pending) = DialogSlot::acquire() else {
        eprintln!(
            "file chooser: another system dialog is already pending; using the in-app selector"
        );
        return PickOutcome::Unavailable;
    };
    let mut runner = SystemRunner;
    pick_with(
        &mut runner,
        env_override.as_deref(),
        interactive,
        kind,
        start,
        title,
    )
}

/// The dialogs one picker action may try, in preference order. It is a trait
/// so tests can prove which backends a call would launch without spawning.
trait Runner {
    fn portal_available(&mut self) -> bool;
    fn helper_installed(&mut self, program: &str) -> bool;
    /// Runs the portal chooser: the outcome and whether a dialog was shown.
    fn portal(
        &mut self,
        kind: PickerKind,
        start: Option<&Path>,
        title: &str,
    ) -> (PickOutcome, bool);
    fn helper(
        &mut self,
        helper: Helper,
        kind: PickerKind,
        start: Option<&Path>,
        title: &str,
    ) -> PickOutcome;
}

/// The real processes behind [`Runner`].
struct SystemRunner;

impl Runner for SystemRunner {
    fn portal_available(&mut self) -> bool {
        #[cfg(test)]
        SYSTEM_LAUNCHES.fetch_add(1, Ordering::Relaxed);
        portal_available()
    }

    fn helper_installed(&mut self, program: &str) -> bool {
        installed_on_path(program)
    }

    fn portal(
        &mut self,
        kind: PickerKind,
        start: Option<&Path>,
        title: &str,
    ) -> (PickOutcome, bool) {
        #[cfg(test)]
        SYSTEM_LAUNCHES.fetch_add(1, Ordering::Relaxed);
        pick_portal(kind, start, title)
    }

    fn helper(
        &mut self,
        helper: Helper,
        kind: PickerKind,
        start: Option<&Path>,
        title: &str,
    ) -> PickOutcome {
        #[cfg(test)]
        SYSTEM_LAUNCHES.fetch_add(1, Ordering::Relaxed);
        pick_with_helper(helper, kind, start, title)
    }
}

/// Counts the real backend launches in this test binary, so a test can prove a
/// suppressed path starts no process. Never enabled outside `cfg(test)`.
#[cfg(test)]
static SYSTEM_LAUNCHES: AtomicU64 = AtomicU64::new(0);

/// One system dialog at a time: a second picker action while one is pending
/// (a double click, a re-entrant menu handler, two threads) is refused instead
/// of stacking windows.
static DIALOG_ACTIVE: AtomicBool = AtomicBool::new(false);

struct DialogSlot;

impl DialogSlot {
    fn acquire() -> Option<Self> {
        DIALOG_ACTIVE
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .ok()
            .map(|_| Self)
    }
}

impl Drop for DialogSlot {
    fn drop(&mut self) {
        DIALOG_ACTIVE.store(false, Ordering::Release);
    }
}

fn pick_with(
    runner: &mut dyn Runner,
    env_override: Option<&str>,
    interactive: bool,
    kind: PickerKind,
    start: Option<&Path>,
    title: &str,
) -> PickOutcome {
    let portal = runner.portal_available();
    match choose_backend(env_override, interactive, portal, |program| {
        runner.helper_installed(program)
    }) {
        Backend::Portal => match runner.portal(kind, start, title) {
            // The portal never showed a dialog (no `gdbus`, no request
            // handle): the helpers are still a native option.
            (PickOutcome::Unavailable, false) => pick_helper(runner, kind, start, title),
            // A dialog was shown, so its answer is final. A close, abort or
            // timeout without a usable answer is a cancel: opening another
            // chooser here would leave the user with two stacked dialogs and
            // no way back to the main window.
            (PickOutcome::Unavailable, true) => PickOutcome::Cancelled,
            (outcome, _) => outcome,
        },
        Backend::Helper(helper) => runner.helper(helper, kind, start, title),
        Backend::InApp => PickOutcome::Unavailable,
    }
}

fn pick_helper(
    runner: &mut dyn Runner,
    kind: PickerKind,
    start: Option<&Path>,
    title: &str,
) -> PickOutcome {
    match choose_helper(None, |program| runner.helper_installed(program)) {
        Some(helper) => runner.helper(helper, kind, start, title),
        None => PickOutcome::Unavailable,
    }
}

fn pick_with_helper(
    helper: Helper,
    kind: PickerKind,
    start: Option<&Path>,
    title: &str,
) -> PickOutcome {
    run_helper_command(helper_command(helper, kind, start, title), dialog_timeout())
}

/// Runs one helper chooser to completion.
///
/// The process is waited on with the dialog timeout and killed and reaped
/// when it outlives it, so a helper whose window was closed but whose process
/// did not exit cannot block the UI forever. The standard output is read on
/// its own thread: a grandchild that inherits the pipe cannot make the wait
/// hang either.
fn run_helper_command(mut command: Command, timeout: Duration) -> PickOutcome {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(_) => return PickOutcome::Unavailable,
    };
    let (sender, lines) = mpsc::channel();
    if let Some(stdout) = child.stdout.take() {
        std::thread::spawn(move || {
            let mut text = String::new();
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                text.push_str(&line);
                text.push('\n');
            }
            let _ = sender.send(text);
        });
    }
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(25));
            }
            // Timed out (or the wait failed): close the dialog ourselves.
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return PickOutcome::Cancelled;
            }
        }
    };
    if !status.success() {
        // Both zenity and kdialog use a non-zero exit for Cancel, and a
        // helper killed by a signal is a closed dialog too.
        return PickOutcome::Cancelled;
    }
    // The process is gone; give the reader a moment to hand over what it
    // printed, but do not wait on an inherited pipe.
    let text = lines
        .recv_timeout(Duration::from_millis(250))
        .unwrap_or_default();
    let path = text.trim().to_owned();
    if path.is_empty() {
        PickOutcome::Cancelled
    } else {
        PickOutcome::Picked(PathBuf::from(path))
    }
}

// ----------------------------------------------------------------------
// XDG desktop portal
// ----------------------------------------------------------------------

/// The portal's well-known name and object.
const PORTAL_DEST: &str = "org.freedesktop.portal.Desktop";
const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";

/// Whether the session bus has a `FileChooser` portal.
///
/// The introspection output is checked for the interface instead of trusting
/// the service name alone: some portal implementations own the name but miss
/// an interface.
fn portal_available() -> bool {
    let output = Command::new("gdbus")
        .args([
            "introspect",
            "--session",
            "--dest",
            PORTAL_DEST,
            "--object-path",
            PORTAL_PATH,
        ])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output();
    match output {
        Ok(output) if output.status.success() => {
            String::from_utf8_lossy(&output.stdout)
                .contains("interface org.freedesktop.portal.FileChooser")
        }
        _ => false,
    }
}

/// One `org.freedesktop.portal.Request.Response` signal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PortalResponse {
    /// The request object path the signal belongs to.
    pub request: String,
    /// 0 success, 1 user cancelled, 2 other error.
    pub code: u32,
    /// `uris` from the results table (file URIs, usually one).
    pub uris: Vec<String>,
}

impl PortalResponse {
    /// What the caller should do with this signal.
    pub fn outcome(&self) -> PickOutcome {
        match self.code {
            0 => match self.uris.first().and_then(|uri| file_uri_to_path(uri)) {
                Some(path) => PickOutcome::Picked(path),
                // A success without a usable URI is a broken portal, not a
                // choice: let the caller try the next dialog.
                None => PickOutcome::Unavailable,
            },
            1 => PickOutcome::Cancelled,
            _ => PickOutcome::Unavailable,
        }
    }
}

/// Turns a `file://` URI into a local path (percent-escapes decoded).
pub fn file_uri_to_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    // file://host/path is only local for an empty or localhost host.
    let (host, path) = match rest.find('/') {
        Some(index) => (&rest[..index], &rest[index..]),
        None => (rest, ""),
    };
    if !host.is_empty() && host != "localhost" {
        return None;
    }
    if path.is_empty() {
        return None;
    }
    Some(PathBuf::from(percent_decode(path)))
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[index + 1..index + 3]).ok();
            if let Some(value) = hex.and_then(|hex| u8::from_str_radix(hex, 16).ok()) {
                out.push(value);
                index += 3;
                continue;
            }
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Quotes `text` as a GVariant text-format string.
fn variant_string(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('\'');
    for character in text.chars() {
        match character {
            '\\' => out.push_str("\\\\"),
            '\'' => out.push_str("\\'"),
            other => out.push(other),
        }
    }
    out.push('\'');
    out
}

/// A fresh `handle_token`, unique within the process and valid in an object
/// path.
fn next_handle_token() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    format!(
        "rosm_{}_{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    )
}

/// The `a{sv}` options for one OpenFile/SaveFile request.
fn portal_options(
    kind: PickerKind,
    start: Option<&Path>,
    handle_token: &str,
) -> String {
    let mut fields = vec![
        format!("'handle_token': <{}>", variant_string(handle_token)),
        "'modal': <true>".to_owned(),
    ];
    if let Some(directory) = start {
        let mut text = directory.to_string_lossy().into_owned();
        if !text.ends_with('/') {
            text.push('/');
        }
        fields.push(format!("'current_folder': <b{}>", variant_string(&text)));
    }
    if kind == PickerKind::Open {
        // The selector opens OSM, GPX, session, style and media files; the
        // filters only group them, "All files" stays available.
        let filters = [
            (
                "OSM files",
                ["*.osm", "*.pbf", "*.xml", "*.gz", "*.bz2", "*.jos", "*.joz"].as_slice(),
            ),
            ("GPX tracks", ["*.gpx"].as_slice()),
            ("ROSM sessions and styles", ["*.rosmsession", "*.mapcss"].as_slice()),
            ("Photos and audio", ["*.png", "*.jpg", "*.jpeg", "*.wav", "*.flac", "*.ogg"].as_slice()),
            ("All files", ["*"].as_slice()),
        ]
        .iter()
        .map(|(name, patterns)| {
            // a(sa(us)): each pattern is (0, glob) or (1, MIME type). The
            // annotation and the uint32 keep GVariant from inferring
            // a(sa(is)), which the portal rejects as an invalid filter list.
            let patterns: Vec<String> = patterns
                .iter()
                .map(|pattern| format!("(uint32 0, {})", variant_string(pattern)))
                .collect();
            format!(
                "({}, [{}])",
                variant_string(name),
                patterns.join(", ")
            )
        })
        .collect::<Vec<_>>()
        .join(", ");
        fields.push(format!("'filters': <@a(sa(us)) [{filters}]>"));
    }
    format!("{{{}}}", fields.join(", "))
}

/// The `gdbus call` arguments for one portal request.
fn portal_call_args(kind: PickerKind, title: &str, options: &str) -> Vec<String> {
    let method = match kind {
        PickerKind::Open => "OpenFile",
        PickerKind::Save => "SaveFile",
    };
    vec![
        "call".to_owned(),
        "--session".to_owned(),
        "--dest".to_owned(),
        PORTAL_DEST.to_owned(),
        "--object-path".to_owned(),
        PORTAL_PATH.to_owned(),
        "--method".to_owned(),
        format!("org.freedesktop.portal.FileChooser.{method}"),
        // parent_window: an x11/wayland foreign handle is not available from
        // eframe's window here; the portal accepts an empty string.
        String::new(),
        title.to_owned(),
        options.to_owned(),
    ]
}

/// The `gdbus monitor` arguments that watch for the Request.Response signal.
fn portal_monitor_args() -> Vec<String> {
    vec![
        "monitor".to_owned(),
        "--session".to_owned(),
        "--dest".to_owned(),
        PORTAL_DEST.to_owned(),
    ]
}

/// The request object path from `gdbus call` output, e.g.
/// `(objectpath '/org/freedesktop/portal/desktop/request/1_6/t123',)`.
///
/// gdbus quotes the object path in real output, while hand-written examples
/// often omit the quotes; both forms are accepted.
pub fn parse_request_path(output: &str) -> Option<String> {
    let start = output.find('/')?;
    let path: String = output[start..]
        .chars()
        .take_while(|character| !matches!(character, '\'' | ',' | ')'))
        .collect();
    path.starts_with('/').then_some(path)
}

/// Parses one `gdbus monitor` line for a Request.Response signal.
pub fn parse_response(line: &str) -> Option<PortalResponse> {
    let marker = ": org.freedesktop.portal.Request.Response (";
    let (request, rest) = line.split_once(marker)?;
    let request = request.trim().to_owned();
    let rest = rest.trim_start();
    let code = rest
        .strip_prefix("uint32 ")?
        .split(|character: char| !character.is_ascii_digit())
        .next()?
        .parse()
        .ok()?;
    // The results are a `a{sv}` dictionary printed as GVariant text; only the
    // `uris` array is used.
    let mut uris = Vec::new();
    if let Some((_, after)) = rest.split_once("'uris': <[")
        && let Some((list, _)) = after.split_once(']')
    {
        let mut chars = list.chars();
        while let Some(character) = chars.next() {
            if character != '\'' {
                continue;
            }
            let mut uri = String::new();
            let mut escaped = false;
            for character in chars.by_ref() {
                if escaped {
                    uri.push(character);
                    escaped = false;
                } else if character == '\\' {
                    escaped = true;
                } else if character == '\'' {
                    break;
                } else {
                    uri.push(character);
                }
            }
            uris.push(uri);
        }
    }
    Some(PortalResponse {
        request,
        code,
        uris,
    })
}

/// A portal chooser may legitimately stay open for a long time, so the
/// no-answer timeout is generous. `ROSM_FILE_DIALOG_TIMEOUT` (seconds)
/// overrides it for constrained environments and tests.
const DEFAULT_DIALOG_TIMEOUT: Duration = Duration::from_secs(30 * 60);

fn dialog_timeout() -> Duration {
    dialog_timeout_from(std::env::var("ROSM_FILE_DIALOG_TIMEOUT").ok().as_deref())
}

fn dialog_timeout_from(value: Option<&str>) -> Duration {
    value
        .and_then(|value| value.trim().parse::<u64>().ok())
        .filter(|seconds| *seconds > 0)
        .map(Duration::from_secs)
        .unwrap_or(DEFAULT_DIALOG_TIMEOUT)
}

/// The `gdbus monitor` child and the lines it prints. Dropping it kills the
/// child, so every early return (and a panic) leaves no helper behind.
struct Monitor {
    child: Child,
    lines: mpsc::Receiver<String>,
}

impl Monitor {
    fn spawn() -> std::io::Result<Self> {
        let mut child = Command::new("gdbus")
            .args(portal_monitor_args())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| std::io::Error::other("gdbus monitor has no stdout"))?;
        let (sender, lines) = mpsc::channel();
        // A reader thread gives the response wait a timeout; killing the child
        // closes the pipe and ends the thread.
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if sender.send(line).is_err() {
                    break;
                }
            }
        });
        Ok(Self { child, lines })
    }

    /// Waits for the monitor's banner: the signal match is installed by then.
    fn ready(&mut self) -> bool {
        self.lines.recv_timeout(Duration::from_secs(10)).is_ok()
    }

    /// The first Response signal for `request`, or `None` on timeout or EOF.
    fn response(&mut self, request: &str, timeout: Duration) -> Option<PortalResponse> {
        let deadline = Instant::now() + timeout;
        loop {
            let left = deadline.checked_duration_since(Instant::now())?;
            let line = self.lines.recv_timeout(left).ok()?;
            if let Some(parsed) = parse_response(&line)
                && parsed.request == request
            {
                return Some(parsed);
            }
        }
    }
}

impl Drop for Monitor {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Asks the portal to close a request that never answered (timeout, monitor
/// EOF). Best effort and bounded: a broken portal must not hang the UI here,
/// so the helper is killed after a couple of seconds.
fn close_request(request: &str) {
    let Ok(mut child) = Command::new("gdbus")
        .args([
            "call",
            "--session",
            "--dest",
            PORTAL_DEST,
            "--object-path",
            request,
            "--method",
            "org.freedesktop.portal.Request.Close",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return;
    };
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return,
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(25));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return;
            }
        }
    }
}

/// A portal request that has not answered yet.
///
/// Dropping it asks the portal to close the request, so a timeout, an early
/// return or a panic cannot leave the dialog open. A normal Response marks it
/// answered and sends no Close (the portal has already destroyed it).
struct PendingRequest {
    path: String,
    answered: bool,
}

impl PendingRequest {
    fn new(path: String) -> Self {
        Self {
            path,
            answered: false,
        }
    }

    fn answered(&mut self) {
        self.answered = true;
    }

    fn needs_close(&self) -> bool {
        !self.answered
    }
}

impl Drop for PendingRequest {
    fn drop(&mut self) {
        if self.needs_close() {
            close_request(&self.path);
        }
    }
}

/// Runs the portal dialog and waits for its Response signal. The bool says
/// whether a dialog was actually shown: when it was, `pick` must not open a
/// second chooser for the same action.
fn pick_portal(kind: PickerKind, start: Option<&Path>, title: &str) -> (PickOutcome, bool) {
    let token = next_handle_token();
    let options = portal_options(kind, start, &token);
    let mut monitor = match Monitor::spawn() {
        Ok(monitor) => monitor,
        Err(_) => return (PickOutcome::Unavailable, false),
    };
    if !monitor.ready() {
        return (PickOutcome::Unavailable, false);
    }
    let call = Command::new("gdbus")
        .args(portal_call_args(kind, title, &options))
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output();
    let (request, shown) = match call {
        Ok(output) if output.status.success() => (
            parse_request_path(&String::from_utf8_lossy(&output.stdout)),
            true,
        ),
        _ => (None, false),
    };
    let Some(path) = request else {
        return (PickOutcome::Unavailable, shown);
    };
    let mut request = PendingRequest::new(path);
    let response = monitor.response(&request.path, dialog_timeout());
    if response.is_some() {
        request.answered();
    }
    (
        response.map_or(PickOutcome::Unavailable, |response| response.outcome()),
        true,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(command: &Command) -> Vec<String> {
        command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn the_helper_is_the_first_installed_one_unless_disabled() {
        let only_kdialog = |program: &str| program == "kdialog";
        assert_eq!(
            choose_helper(None, only_kdialog),
            Some(Helper::Kdialog)
        );
        assert_eq!(
            choose_helper(None, |program| program == "zenity" || program == "kdialog"),
            Some(Helper::Zenity)
        );
        assert_eq!(choose_helper(None, |_| false), None);
        for off in ["0", "off", "false", "NO"] {
            assert_eq!(
                choose_helper(Some(off), |_| true),
                None,
                "{off} disables the native dialog"
            );
        }
        assert_eq!(choose_helper(Some("1"), |_| true), Some(Helper::Zenity));
    }

    #[test]
    fn the_portal_is_preferred_and_the_helpers_are_the_fallback() {
        let installed = |program: &str| program == "zenity";
        assert_eq!(choose_backend(None, true, true, installed), Backend::Portal);
        assert_eq!(
            choose_backend(None, true, false, installed),
            Backend::Helper(Helper::Zenity)
        );
        assert_eq!(
            choose_backend(None, true, false, |_| false),
            Backend::InApp
        );
        // The override disables the portal too, not only the helpers.
        assert_eq!(
            choose_backend(Some("off"), true, true, installed),
            Backend::InApp
        );
    }

    #[test]
    fn non_interactive_runs_never_choose_a_system_backend() {
        let everything = |_: &str| true;
        for env in [None, Some("1")] {
            assert_eq!(
                choose_backend(env, false, true, everything),
                Backend::InApp,
                "{env:?}: no portal or helper in a scripted/test run"
            );
        }
        assert!(!system_dialog_allowed(None, false));
        assert!(system_dialog_allowed(None, true));
        assert!(!system_dialog_allowed(Some("0"), true));
        assert!(!system_dialog_allowed(Some("no"), true));
    }

    #[test]
    fn zenity_gets_a_file_or_save_selector_with_the_start_directory() {
        let start = Path::new("/home/user/maps");
        let open = helper_command(Helper::Zenity, PickerKind::Open, Some(start), "Open");
        assert_eq!(args(&open)[..4], ["--file-selection", "--title", "Open", "--filename"]);
        assert_eq!(args(&open)[4], "/home/user/maps");
        let save = helper_command(Helper::Zenity, PickerKind::Save, None, "Save");
        let save = args(&save);
        assert!(save.contains(&"--save".to_owned()), "{save:?}");
        assert!(save.contains(&"--confirm-overwrite".to_owned()), "{save:?}");
    }

    #[test]
    fn kdialog_uses_its_own_verbs_after_the_title() {
        let open = args(&helper_command(Helper::Kdialog, PickerKind::Open, None, "Open"));
        assert_eq!(open[..3], ["--title", "Open", "--getopenfilename"]);
        let save = args(&helper_command(Helper::Kdialog, PickerKind::Save, None, "Save"));
        assert_eq!(save[..3], ["--title", "Save", "--getsavefilename"]);
    }

    #[test]
    fn the_portal_call_names_the_method_the_parent_and_the_options() {
        let options = portal_options(PickerKind::Open, None, "rosm_7_0");
        let call = portal_call_args(PickerKind::Open, "Open file", &options);
        assert_eq!(call[..2], ["call", "--session"]);
        assert_eq!(
            call[6..9],
            [
                "--method",
                "org.freedesktop.portal.FileChooser.OpenFile",
                ""
            ]
        );
        assert_eq!(call[9], "Open file");
        assert_eq!(call[10], options);
        let save = portal_call_args(PickerKind::Save, "Save File", &options);
        assert_eq!(
            save[7],
            "org.freedesktop.portal.FileChooser.SaveFile"
        );
    }

    #[test]
    fn portal_options_carry_the_token_filters_and_start_folder() {
        let options = portal_options(PickerKind::Open, Some(Path::new("/home/user")), "token_1");
        assert!(options.starts_with("{'handle_token': <'token_1'>"), "{options}");
        assert!(options.contains("'modal': <true>"), "{options}");
        assert!(options.contains("'current_folder': <b'/home/user/'>"), "{options}");
        // The portal validates the filter list as a(sa(us)); an inferred
        // a(sa(is)) is rejected before any dialog is shown.
        assert!(options.contains("'filters': <@a(sa(us)) ["), "{options}");
        assert!(
            options.contains("('OSM files', [(uint32 0, '*.osm'), (uint32 0, '*.pbf')"),
            "{options}"
        );
        assert!(options.contains("('All files', [(uint32 0, '*')])"), "{options}");
        // A save dialog asks for a name, so it gets no open filters.
        let save = portal_options(PickerKind::Save, None, "token_2");
        assert!(!save.contains("'filters'"), "{save}");
        assert!(!save.contains("current_folder"), "{save}");
    }

    #[test]
    fn portal_options_quote_awkward_values() {
        let options = portal_options(
            PickerKind::Save,
            Some(Path::new("/home/o'brien\\maps")),
            "token",
        );
        assert!(
            options.contains("<b'/home/o\\'brien\\\\maps/'>"),
            "{options}"
        );
        assert!(!options.contains("o'brien"), "{options}");
    }

    #[test]
    fn the_request_path_is_read_from_the_call_output() {
        // Real gdbus output quotes the object path.
        assert_eq!(
            parse_request_path(
                "(objectpath '/org/freedesktop/portal/desktop/request/1_6/t123',)"
            )
            .as_deref(),
            Some("/org/freedesktop/portal/desktop/request/1_6/t123")
        );
        assert_eq!(
            parse_request_path(
                "(objectpath /org/freedesktop/portal/desktop/request/1_6/t123,)"
            )
            .as_deref(),
            Some("/org/freedesktop/portal/desktop/request/1_6/t123")
        );
        assert_eq!(parse_request_path("()"), None);
        assert_eq!(parse_request_path("garbage"), None);
    }

    #[test]
    fn a_response_signal_gives_the_uri_and_the_code() {
        let line = "/org/freedesktop/portal/desktop/request/1_6/t123: \
                    org.freedesktop.portal.Request.Response (uint32 0, \
                    {'uris': <['file:///home/user/My%20map.osm']>, \
                     'choices': <@a(ss) []>})";
        let response = parse_response(line).unwrap();
        assert_eq!(
            response.request,
            "/org/freedesktop/portal/desktop/request/1_6/t123"
        );
        assert_eq!(response.code, 0);
        assert_eq!(response.uris, ["file:///home/user/My%20map.osm"]);
        assert_eq!(
            response.outcome(),
            PickOutcome::Picked(PathBuf::from("/home/user/My map.osm"))
        );
        // A cancel closes the dialog; an error falls back to the next chooser.
        let cancel = parse_response(
            "/r/1: org.freedesktop.portal.Request.Response (uint32 1, {})",
        )
        .unwrap();
        assert_eq!(cancel.outcome(), PickOutcome::Cancelled);
        let error = parse_response(
            "/r/2: org.freedesktop.portal.Request.Response (uint32 2, {})",
        )
        .unwrap();
        assert_eq!(error.outcome(), PickOutcome::Unavailable);
        // A success without a URI is a broken portal, not a choice.
        let empty = parse_response(
            "/r/3: org.freedesktop.portal.Request.Response (uint32 0, {})",
        )
        .unwrap();
        assert_eq!(empty.outcome(), PickOutcome::Unavailable);
    }

    #[test]
    fn unrelated_monitor_lines_are_ignored() {
        assert_eq!(
            parse_response("Monitoring signals from all objects owned by x"),
            None
        );
        assert_eq!(
            parse_response(
                "/x: org.freedesktop.portal.Settings.SettingChanged ('a', 'b')"
            ),
            None
        );
    }

    #[test]
    fn file_uris_decode_and_other_hosts_are_refused() {
        assert_eq!(
            file_uri_to_path("file:///tmp/a%20b.osm"),
            Some(PathBuf::from("/tmp/a b.osm"))
        );
        assert_eq!(
            file_uri_to_path("file://localhost/tmp/a.osm"),
            Some(PathBuf::from("/tmp/a.osm"))
        );
        assert_eq!(file_uri_to_path("file://otherhost/tmp/a.osm"), None);
        assert_eq!(file_uri_to_path("https://example.test/a.osm"), None);
        assert_eq!(file_uri_to_path("file://"), None);
    }

    #[test]
    fn a_suppressed_pick_launches_no_process() {
        let before = SYSTEM_LAUNCHES.load(Ordering::Relaxed);
        assert_eq!(
            pick(PickerKind::Open, None, "Open file", false),
            PickOutcome::Unavailable
        );
        assert_eq!(
            SYSTEM_LAUNCHES.load(Ordering::Relaxed),
            before,
            "a non-interactive pick must not start gdbus or a helper"
        );
    }

    /// Records which backends one picker action would run.
    #[derive(Default)]
    struct MockRunner {
        portal_available: bool,
        helpers: Vec<&'static str>,
        calls: Vec<String>,
        portal_result: Option<(PickOutcome, bool)>,
        helper_result: Option<PickOutcome>,
    }

    impl Runner for MockRunner {
        fn portal_available(&mut self) -> bool {
            self.portal_available
        }

        fn helper_installed(&mut self, program: &str) -> bool {
            self.helpers.contains(&program)
        }

        fn portal(
            &mut self,
            kind: PickerKind,
            _start: Option<&Path>,
            _title: &str,
        ) -> (PickOutcome, bool) {
            self.calls.push(format!("portal:{kind:?}"));
            self.portal_result
                .clone()
                .unwrap_or((PickOutcome::Unavailable, false))
        }

        fn helper(
            &mut self,
            helper: Helper,
            kind: PickerKind,
            _start: Option<&Path>,
            _title: &str,
        ) -> PickOutcome {
            self.calls
                .push(format!("helper:{kind:?}:{}", helper.program()));
            self.helper_result.clone().unwrap_or(PickOutcome::Cancelled)
        }
    }

    fn mock() -> MockRunner {
        MockRunner {
            portal_available: true,
            helpers: vec!["zenity"],
            ..MockRunner::default()
        }
    }

    #[test]
    fn one_interactive_picker_action_runs_exactly_one_backend() {
        let mut runner = mock();
        runner.portal_result = Some((PickOutcome::Picked(PathBuf::from("/picked.osm")), true));
        assert_eq!(
            pick_with(&mut runner, None, true, PickerKind::Open, None, "Open"),
            PickOutcome::Picked(PathBuf::from("/picked.osm"))
        );
        assert_eq!(runner.calls, ["portal:Open"]);
    }

    #[test]
    fn a_cancelled_portal_dialog_does_not_open_a_helper_too() {
        let mut runner = mock();
        runner.portal_result = Some((PickOutcome::Cancelled, true));
        assert_eq!(
            pick_with(&mut runner, None, true, PickerKind::Save, None, "Save"),
            PickOutcome::Cancelled
        );
        assert_eq!(runner.calls, ["portal:Save"]);
    }

    #[test]
    fn only_an_unanswered_portal_request_is_closed_on_drop() {
        // A Response (a pick or a cancel) means the portal is done with the
        // request; a dropped unanswered one still needs Request.Close.
        let mut request = PendingRequest::new("/r/1".to_owned());
        assert!(request.needs_close());
        request.answered();
        assert!(!request.needs_close());
        drop(request);
    }

    #[test]
    fn a_shown_portal_that_aborts_is_a_cancel_not_a_second_dialog() {
        // The dialog was shown but closed/aborted without a usable answer.
        // Opening the helper or the in-app selector now would stack a second
        // chooser on top of the action the user just cancelled.
        let mut runner = mock();
        runner.portal_result = Some((PickOutcome::Unavailable, true));
        assert_eq!(
            pick_with(&mut runner, None, true, PickerKind::Open, None, "Open"),
            PickOutcome::Cancelled
        );
        assert_eq!(runner.calls, ["portal:Open"]);
    }

    #[cfg(unix)]
    #[test]
    fn a_closed_or_failed_helper_process_is_a_cancel() {
        let mut exit_one = Command::new("sh");
        exit_one.args(["-c", "exit 1"]);
        assert_eq!(
            run_helper_command(exit_one, Duration::from_secs(5)),
            PickOutcome::Cancelled
        );
        let mut killed = Command::new("sh");
        killed.args(["-c", "kill -TERM $$"]);
        assert_eq!(
            run_helper_command(killed, Duration::from_secs(5)),
            PickOutcome::Cancelled
        );
        // A helper that prints nothing selected nothing.
        let mut empty = Command::new("sh");
        empty.args(["-c", "exit 0"]);
        assert_eq!(
            run_helper_command(empty, Duration::from_secs(5)),
            PickOutcome::Cancelled
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_helper_that_never_exits_is_killed_at_the_timeout() {
        let mut command = Command::new("sh");
        command.args(["-c", "sleep 30"]);
        let started = Instant::now();
        assert_eq!(
            run_helper_command(command, Duration::from_millis(150)),
            PickOutcome::Cancelled
        );
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "the helper wait ignored its timeout: {:?}",
            started.elapsed()
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_helper_that_prints_a_path_picks_it() {
        let mut command = Command::new("sh");
        command.args(["-c", "printf '/home/user/track.gpx\\n'"]);
        assert_eq!(
            run_helper_command(command, Duration::from_secs(5)),
            PickOutcome::Picked(PathBuf::from("/home/user/track.gpx"))
        );
    }

    #[cfg(unix)]
    #[test]
    fn an_unstartable_helper_is_unavailable() {
        let command = Command::new("/nonexistent/rosm-file-helper");
        assert_eq!(
            run_helper_command(command, Duration::from_secs(1)),
            PickOutcome::Unavailable
        );
    }

    #[test]
    fn a_portal_that_showed_nothing_falls_back_to_one_helper() {
        let mut runner = mock();
        runner.portal_result = Some((PickOutcome::Unavailable, false));
        runner.helper_result = Some(PickOutcome::Picked(PathBuf::from("/zenity.osm")));
        assert_eq!(
            pick_with(&mut runner, None, true, PickerKind::Open, None, "Open"),
            PickOutcome::Picked(PathBuf::from("/zenity.osm"))
        );
        assert_eq!(runner.calls, ["portal:Open", "helper:Open:zenity"]);
    }

    #[test]
    fn only_one_system_dialog_can_be_pending() {
        let first = DialogSlot::acquire().expect("the first dialog starts");
        assert!(DialogSlot::acquire().is_none(), "a second is refused");
        drop(first);
        assert!(
            DialogSlot::acquire().is_some(),
            "the slot is free once the dialog ends"
        );
    }

    #[test]
    fn the_response_wait_skips_other_requests_and_times_out() {
        use std::sync::mpsc::{Receiver, Sender};
        let (sender, receiver): (Sender<String>, Receiver<String>) = mpsc::channel();
        let mut monitor = Monitor {
            child: Command::new("true").spawn().expect("true starts"),
            lines: receiver,
        };
        sender
            .send("/r/other: org.freedesktop.portal.Request.Response (uint32 1, {})".to_owned())
            .expect("sent");
        sender
            .send("/r/mine: org.freedesktop.portal.Request.Response (uint32 0, {'uris': <['file:///a.osm']>})".to_owned())
            .expect("sent");
        let response = monitor
            .response("/r/mine", Duration::from_secs(1))
            .expect("the matching response");
        assert_eq!(response.code, 0);
        // Nothing else arrives: the wait ends at the deadline instead of
        // blocking forever on the pipe.
        let started = Instant::now();
        assert_eq!(monitor.response("/r/mine", Duration::from_millis(20)), None);
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn the_dialog_timeout_is_configurable_and_never_zero() {
        assert_eq!(dialog_timeout_from(None), DEFAULT_DIALOG_TIMEOUT);
        assert_eq!(dialog_timeout_from(Some("5")), Duration::from_secs(5));
        assert_eq!(dialog_timeout_from(Some("0")), DEFAULT_DIALOG_TIMEOUT);
        assert_eq!(dialog_timeout_from(Some("bad")), DEFAULT_DIALOG_TIMEOUT);
    }
}
