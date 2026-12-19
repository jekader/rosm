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
//! The helpers (and the portal) are ordinary processes: the dialog blocks the
//! caller until the user picks or cancels, exactly like a modal file chooser.

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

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
    /// The user closed the native dialog.
    Cancelled,
    /// No native helper is installed (or it could not be started): the caller
    /// should open the in-app dialog.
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

/// Picks the first installed helper. `installed` is injected so the choice is
/// testable without touching `PATH`.
fn choose_helper(
    env_override: Option<&str>,
    installed: impl Fn(&str) -> bool,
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
    portal_available: bool,
    installed: impl Fn(&str) -> bool,
) -> Backend {
    if disabled_by_env(env_override) {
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

/// Tries the native chooser and falls back to [`PickOutcome::Unavailable`].
pub fn pick(kind: PickerKind, start: Option<&Path>, title: &str) -> PickOutcome {
    let env_override = std::env::var("ROSM_SYSTEM_FILE_DIALOG").ok();
    let portal = !disabled_by_env(env_override.as_deref()) && portal_available();
    match choose_backend(env_override.as_deref(), portal, installed_on_path) {
        Backend::Portal => match pick_portal(kind, start, title) {
            // A working portal that failed (no `gdbus`, no reply, protocol
            // error) falls through to the helpers instead of losing the
            // native dialog entirely. A cancel is the user's answer.
            PickOutcome::Unavailable => pick_helper(kind, start, title),
            outcome => outcome,
        },
        Backend::Helper(helper) => pick_with_helper(helper, kind, start, title),
        Backend::InApp => PickOutcome::Unavailable,
    }
}

fn pick_helper(kind: PickerKind, start: Option<&Path>, title: &str) -> PickOutcome {
    match choose_helper(None, installed_on_path) {
        Some(helper) => pick_with_helper(helper, kind, start, title),
        None => PickOutcome::Unavailable,
    }
}

fn pick_with_helper(
    helper: Helper,
    kind: PickerKind,
    start: Option<&Path>,
    title: &str,
) -> PickOutcome {
    let output = match helper_command(helper, kind, start, title).output() {
        Ok(output) => output,
        Err(_) => return PickOutcome::Unavailable,
    };
    if !output.status.success() {
        // Both zenity and kdialog use a non-zero exit for Cancel.
        return PickOutcome::Cancelled;
    }
    let path = String::from_utf8_lossy(&output.stdout).trim().to_owned();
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
            // a(sa(us)): each pattern is (0, glob) or (1, MIME type).
            let patterns: Vec<String> = patterns
                .iter()
                .map(|pattern| format!("(0, {})", variant_string(pattern)))
                .collect();
            format!(
                "({}, [{}])",
                variant_string(name),
                patterns.join(", ")
            )
        })
        .collect::<Vec<_>>()
        .join(", ");
        fields.push(format!("'filters': <[{filters}]>"));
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
/// `(objectpath /org/freedesktop/portal/desktop/request/1_6/t123,)`.
pub fn parse_request_path(output: &str) -> Option<String> {
    let rest = output
        .split_once("objectpath ")
        .map(|(_, rest)| rest)?
        .trim();
    let path = rest.trim_end_matches([')', ',']).trim();
    path.starts_with('/').then(|| path.to_owned())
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

/// Runs the portal dialog and waits for its Response signal. Returns
/// [`PickOutcome::Unavailable`] on any protocol or helper failure so `pick`
/// can fall back.
fn pick_portal(kind: PickerKind, start: Option<&Path>, title: &str) -> PickOutcome {
    let token = next_handle_token();
    let options = portal_options(kind, start, &token);
    let mut monitor = match Command::new("gdbus")
        .args(portal_monitor_args())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(child) => child,
        Err(_) => return PickOutcome::Unavailable,
    };
    let Some(stdout) = monitor.stdout.take() else {
        let _ = monitor.kill();
        return PickOutcome::Unavailable;
    };
    let mut lines = BufReader::new(stdout).lines();
    // The banner line is printed after the signal match is installed, so no
    // Response can be missed once it has been read.
    if lines.next().is_none() {
        let _ = monitor.kill();
        let _ = monitor.wait();
        return PickOutcome::Unavailable;
    }
    let call = Command::new("gdbus")
        .args(portal_call_args(kind, title, &options))
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output();
    let request = match call {
        Ok(output) if output.status.success() => {
            parse_request_path(&String::from_utf8_lossy(&output.stdout))
        }
        _ => None,
    };
    let outcome = match request {
        Some(request) => {
            let mut response = None;
            for line in lines.by_ref() {
                let Ok(line) = line else { break };
                if let Some(parsed) = parse_response(&line)
                    && parsed.request == request
                {
                    response = Some(parsed);
                    break;
                }
            }
            response.map_or(PickOutcome::Unavailable, |response| response.outcome())
        }
        None => PickOutcome::Unavailable,
    };
    let _ = monitor.kill();
    let _ = monitor.wait();
    outcome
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
        assert_eq!(choose_backend(None, true, installed), Backend::Portal);
        assert_eq!(
            choose_backend(None, false, installed),
            Backend::Helper(Helper::Zenity)
        );
        assert_eq!(
            choose_backend(None, false, |_| false),
            Backend::InApp
        );
        // The override disables the portal too, not only the helpers.
        assert_eq!(
            choose_backend(Some("off"), true, installed),
            Backend::InApp
        );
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
        assert!(options.contains("('OSM files', [(0, '*.osm'), (0, '*.pbf')"), "{options}");
        assert!(options.contains("('All files', [(0, '*')])"), "{options}");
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
}
