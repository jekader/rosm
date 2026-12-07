//! The `runjosm` command: also the default when argv names no subcommand.
//!
//! The JOSM GUI is not part of this build. When the Rust GUI (`rosm-gui`) is installed next to
//! this binary or on PATH it takes the request; otherwise the front door prints one line and
//! exits non-zero instead of falling back to Java (which would only print a headless stack trace).

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use clap::ArgMatches;

/// The Rust GUI executable.
const GUI: &str = "rosm-gui";

/// Printed when no Rust GUI can take the request.
pub const NO_GUI: &str = "the JOSM GUI is not part of this build; open files with `rosm-gui <file>` (Rust GUI) or use `rosm edit`, `rosm validate`, `rosm project`";

/// Front-door entry for the root command: `--version`, `--help`, and `runjosm` (explicit or
/// the default when argv names no subcommand). The static help text is marked for translation
/// through the `i18n-rs` unit; this build has no translation catalog, so it prints the source.
pub fn run(command: &str, matches: &ArgMatches) -> ExitCode {
    match root(matches) {
        Some(code) => code,
        None => crate::cli::no_handler(command),
    }
}

fn root(matches: &ArgMatches) -> Option<ExitCode> {
    if matches.get_count("version") > 0 {
        print!("{}", crate::help::version());
        return Some(ExitCode::SUCCESS);
    }
    if matches.get_count("help") > 0 {
        print!("{}", crate::help::help());
        return Some(ExitCode::SUCCESS);
    }
    let positionals: Vec<OsString> = matches
        .get_many::<OsString>("args")
        .map(|vals| vals.cloned().collect())
        .unwrap_or_default();
    Some(start(&positionals))
}

/// Handles a runjosm command line (the leading `runjosm` word included, when given).
pub fn start(args: &[OsString]) -> ExitCode {
    let args = match args.first() {
        // The original dispatches on argv[0] only.
        Some(first) if first == "runjosm" => &args[1..],
        _ => args,
    };
    // The original's parser answers these wherever they appear on the line, without a window.
    if has(args, &["--help", "-h"]) {
        print!("{}", crate::help::help());
        return ExitCode::SUCCESS;
    }
    if has(args, &["--version", "-v"]) {
        print!("{}", crate::help::version());
        return ExitCode::SUCCESS;
    }
    let Some(files) = gui_args(args) else {
        return no_gui();
    };
    match find_gui() {
        Some(gui) => launch(&gui, &files),
        None => no_gui(),
    }
}

fn no_gui() -> ExitCode {
    eprintln!("rosm: {NO_GUI}");
    ExitCode::from(1)
}

fn is(arg: &OsString, name: &str) -> bool {
    arg.as_os_str() == std::ffi::OsStr::new(name)
}

fn has(args: &[OsString], names: &[&str]) -> bool {
    args.iter()
        .take_while(|arg| !is(arg, "--"))
        .any(|arg| names.iter().any(|name| is(arg, name)))
}

/// The file arguments a GUI can open, or `None` when the line asks for something only JOSM can
/// do (a bounding box, a URL, a missing file).
///
/// JOSM-only options are skipped: the GUI has no use for `--geometry`, `--set` or `--selection`.
/// A `--download=<filename>` still names a file, so it is kept.
fn gui_args(args: &[OsString]) -> Option<Vec<OsString>> {
    let mut files = Vec::new();
    let mut positional = true;
    for arg in args {
        let text = arg.to_str();
        if positional && text == Some("--") {
            positional = false;
            continue;
        }
        if positional
            && let Some(text) = text
            && text.starts_with('-')
        {
            if let Some(value) = text.strip_prefix("--download=")
                && Path::new(value).is_file()
            {
                files.push(OsString::from(value));
            }
            continue;
        }
        if Path::new(arg).is_file() {
            files.push(arg.clone());
        } else {
            return None;
        }
    }
    Some(files)
}

/// `rosm-gui` next to this binary first, then on PATH.
fn find_gui() -> Option<PathBuf> {
    let name = format!("{GUI}{}", std::env::consts::EXE_SUFFIX);
    if let Some(dir) = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
    {
        let candidate = dir.join(&name);
        if executable(&candidate) {
            return Some(candidate);
        }
    }
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(&name))
        .find(|candidate| executable(candidate))
}

fn executable(path: &Path) -> bool {
    let Ok(meta) = path.metadata() else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// The `PATH` the GUI child gets: the directory it was found in first, then the current one.
fn gui_path(gui: &Path) -> Option<OsString> {
    let dir = gui.parent()?;
    let mut dirs = vec![dir.to_path_buf()];
    if let Some(path) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&path));
    }
    std::env::join_paths(dirs).ok()
}

/// Replaces this process with the GUI (Unix), so its exit code is the GUI's.
#[cfg(unix)]
fn launch(gui: &Path, files: &[OsString]) -> ExitCode {
    use std::os::unix::process::CommandExt;
    let mut command = Command::new("rosm-gui");
    command.args(files);
    if let Some(path) = gui_path(gui) {
        command.env("PATH", path);
    }
    let error = command.exec();
    eprintln!("rosm: cannot run `{}`: {error}", gui.display());
    ExitCode::from(1)
}

#[cfg(not(unix))]
fn launch(gui: &Path, files: &[OsString]) -> ExitCode {
    let mut command = Command::new("rosm-gui");
    command.args(files);
    if let Some(path) = gui_path(gui) {
        command.env("PATH", path);
    }
    match command.status() {
        Ok(status) => ExitCode::from(status.code().map_or(1, |code| (code & 0xff) as u8)),
        Err(error) => {
            eprintln!("rosm: cannot run `{}`: {error}", gui.display());
            ExitCode::from(1)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(args: &[&str]) -> Vec<OsString> {
        args.iter().map(OsString::from).collect()
    }

    #[test]
    fn josm_only_options_are_skipped() {
        let dir = std::env::temp_dir().join(format!("rosm-runjosm-args-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let input = dir.join("input.osm");
        std::fs::write(&input, "<osm/>").unwrap();
        let input = input.into_os_string();
        let input_str = input.to_string_lossy().into_owned();

        assert_eq!(
            gui_args(&line(&[
                "--geometry=800x600",
                &input_str,
                "--selection=name:A",
            ]))
            .unwrap(),
            vec![input.clone()]
        );
        assert_eq!(
            gui_args(&line(&[&format!("--download={input_str}")])).unwrap(),
            vec![input]
        );
        // A bounding box or URL is not a file: the GUI cannot take it.
        assert!(gui_args(&line(&["43.2,11.1,43.4,11.4"])).is_none());
        assert!(gui_args(&line(&["https://example.org/#map=13"])).is_none());
        std::fs::remove_dir_all(dir).ok();
    }
}
