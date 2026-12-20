//! Best-effort native file chooser.
//!
//! The GUI's own selector is `egui-file-dialog`, which runs everywhere but
//! looks different from the desktop. On Linux the preferred native dialog is
//! the XDG desktop portal (`org.freedesktop.portal.FileChooser` over D-Bus),
//! which is what sandboxed apps and modern desktops use; it is spoken
//! directly by [`crate::portal`] over the session bus. When the session bus or
//! the portal is missing the common helper dialogs (`zenity`, `kdialog`,
//! `qarma`, `yad`) are tried, and the in-app dialog is the fallback when none
//! is installed (or when the spawn fails). `ROSM_SYSTEM_FILE_DIALOG=0|off|false`
//! forces the in-app dialog.
//!
//! System choosers are opt-in: only the interactive GUI passes
//! `interactive = true`, so scripted, headless, agent and test runs can never
//! spawn a visible dialog by accident. At most one dialog runs at a time, and
//! the helper processes are killed when the dialog ends, times out or the call
//! unwinds.
//!
//! The chooser is modal: the dialog blocks the caller until the user picks or
//! cancels, exactly like a file chooser window.

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};
#[cfg(test)]
use std::sync::atomic::AtomicU64;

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
    /// The XDG desktop portal over D-Bus.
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
/// anything (`--file-dialog-probe`): the portal probe only asks the session
/// bus for the portal name and the helper probe is a `PATH` check, never a
/// dialog.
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
            "unavailable (no session bus or no desktop portal)"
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
            // The portal never showed a dialog (no session bus, no portal
            // service, no request handle): the helpers are still a native
            // option.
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

fn portal_available() -> bool {
    crate::portal::available()
}

/// Maps one portal Response onto the picker outcome.
fn portal_outcome(code: u32, uris: &[String]) -> PickOutcome {
    match code {
        0 => uris
            .first()
            .and_then(|uri| file_uri_to_path(uri))
            // A success without a usable URI is a broken portal, not a
            // choice: let the caller try the next dialog.
            .map(PickOutcome::Picked)
            .unwrap_or(PickOutcome::Unavailable),
        1 => PickOutcome::Cancelled,
        _ => PickOutcome::Unavailable,
    }
}

/// Runs the portal dialog and waits for its Response. The bool says whether a
/// dialog was actually requested: when it was, `pick` must not open a second
/// chooser for the same action.
fn pick_portal(kind: PickerKind, start: Option<&Path>, title: &str) -> (PickOutcome, bool) {
    let kind = match kind {
        PickerKind::Open => crate::portal::Kind::Open,
        PickerKind::Save => crate::portal::Kind::Save,
    };
    let (response, shown) = crate::portal::choose(kind, start, title, dialog_timeout());
    let outcome = response.map_or(PickOutcome::Unavailable, |response| {
        portal_outcome(response.code, &response.uris)
    });
    (outcome, shown)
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
    fn portal_responses_map_to_the_picker_outcome() {
        assert_eq!(
            portal_outcome(0, &["file:///home/user/a.osm".to_owned()]),
            PickOutcome::Picked(PathBuf::from("/home/user/a.osm"))
        );
        // Closing the chooser without a file is a cancelled action; a portal
        // error or a success without a URI is only a fallback when nothing
        // was shown.
        assert_eq!(portal_outcome(1, &[]), PickOutcome::Cancelled);
        assert_eq!(portal_outcome(2, &[]), PickOutcome::Unavailable);
        assert_eq!(portal_outcome(0, &[]), PickOutcome::Unavailable);
        assert_eq!(
            portal_outcome(0, &["https://example.test/a".to_owned()]),
            PickOutcome::Unavailable
        );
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
            "a non-interactive pick must not start a helper"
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
    fn the_dialog_timeout_is_configurable_and_never_zero() {
        assert_eq!(dialog_timeout_from(None), DEFAULT_DIALOG_TIMEOUT);
        assert_eq!(dialog_timeout_from(Some("5")), Duration::from_secs(5));
        assert_eq!(dialog_timeout_from(Some("0")), DEFAULT_DIALOG_TIMEOUT);
        assert_eq!(dialog_timeout_from(Some("bad")), DEFAULT_DIALOG_TIMEOUT);
    }
}
