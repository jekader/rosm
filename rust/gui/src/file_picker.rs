//! Best-effort native file chooser.
//!
//! The GUI's own selector is `egui-file-dialog`, which runs everywhere but
//! looks different from the desktop. On Linux the common native helpers
//! (`zenity`, `kdialog`, `qarma`, `yad`) can show the real system dialog, so
//! they are tried first and the in-app dialog is the fallback when none is
//! installed (or when the spawn fails). `ROSM_SYSTEM_FILE_DIALOG=0|off|false`
//! forces the in-app dialog.
//!
//! The helpers are ordinary processes: the dialog blocks the caller until the
//! user picks or cancels, exactly like a modal file chooser.

use std::path::{Path, PathBuf};
use std::process::Command;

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

fn installed_on_path(program: &str) -> bool {
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path).any(|dir| {
        let candidate = dir.join(program);
        candidate.is_file()
    })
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
    let Some(helper) = choose_helper(env_override.as_deref(), installed_on_path) else {
        return PickOutcome::Unavailable;
    };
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
}
