//! The `runjosm` front door: the Rust GUI takes the request when it is installed, otherwise one
//! clear message and a non-zero exit - never a Java GUI.

#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::{Mutex, MutexGuard};

/// These tests share this process's file descriptors: while one test copies or writes an
/// executable, a `fork` in another test inherits the still-open write descriptor, and the
/// next `exec` of that file fails with `ETXTBSY` ("Text file busy"). Running the tests one
/// at a time removes the overlap; each test takes milliseconds.
static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("rosm-runjosm-{}-{name}", std::process::id()));
    std::fs::remove_dir_all(&dir).ok();
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A copy of `rosm` in a directory of its own, so no `rosm-gui` can sit next to it by accident.
fn rosm_in(dir: &Path) -> PathBuf {
    let exe = dir.join("rosm");
    std::fs::copy(env!("CARGO_BIN_EXE_rosm"), &exe).unwrap();
    std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
    exe
}

fn write_exec(path: &Path, script: &str) {
    std::fs::write(path, script).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn run(exe: &Path, path: &Path, args: &[&str]) -> Output {
    Command::new(exe)
        .args(args)
        .env_clear()
        .env("PATH", path)
        .output()
        .expect("run rosm")
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn gui_on_path_gets_the_file_and_its_exit_code_passes_through() {
    let _serial = serial();
    let dir = temp_dir("gui");
    let exe = rosm_in(&dir);
    let bin = dir.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let log = dir.join("gui-args");
    write_exec(
        &bin.join("rosm-gui"),
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\nexit 7\n",
            log.display()
        ),
    );
    let input = dir.join("input.osm");
    std::fs::write(&input, "<osm/>").unwrap();
    let input = input.to_str().unwrap();

    // Both spellings: the explicit command and the default with no subcommand.
    for args in [vec![input], vec!["runjosm", input]] {
        let output = run(&exe, &bin, &args);
        assert_eq!(output.status.code(), Some(7), "stderr: {}", stderr(&output));
        assert_eq!(std::fs::read_to_string(&log).unwrap().trim_end(), input);
        std::fs::remove_file(&log).ok();
    }
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn gui_next_to_the_binary_is_used_without_path() {
    let _serial = serial();
    let dir = temp_dir("same-dir");
    let exe = rosm_in(&dir);
    let log = dir.join("gui-args");
    write_exec(
        &dir.join("rosm-gui"),
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\nexit 3\n",
            log.display()
        ),
    );
    let input = dir.join("input.osm");
    std::fs::write(&input, "<osm/>").unwrap();
    let empty = dir.join("empty-path");
    std::fs::create_dir_all(&empty).unwrap();

    let output = run(&exe, &empty, &[input.to_str().unwrap()]);
    assert_eq!(output.status.code(), Some(3), "stderr: {}", stderr(&output));
    assert_eq!(
        std::fs::read_to_string(&log).unwrap().trim_end(),
        input.to_str().unwrap()
    );
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn without_gui_one_message_nonzero_exit_and_no_java() {
    let _serial = serial();
    let dir = temp_dir("no-gui");
    let exe = rosm_in(&dir);
    let bin = dir.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    // Stand-ins that would record any fallback to the original.
    let marker = dir.join("spawned");
    for name in ["java", "sh"] {
        write_exec(
            &bin.join(name),
            &format!("#!/bin/sh\necho {name} >> '{}'\nexit 0\n", marker.display()),
        );
    }
    let fallback_log = dir.join("fallback.log");
    let input = dir.join("input.osm");
    std::fs::write(&input, "<osm/>").unwrap();

    let output = Command::new(&exe)
        .arg(&input)
        .env_clear()
        .env("PATH", &bin)
        .env("RUST_ANYTHING_FALLBACK_LOG", &fallback_log)
        .output()
        .unwrap();

    assert_eq!(output.status.code(), Some(1), "stderr: {}", stderr(&output));
    let err = stderr(&output);
    assert!(
        err.contains("the JOSM GUI is not part of this build"),
        "{err}"
    );
    assert!(err.contains("`rosm-gui <file>`"), "{err}");
    assert!(err.contains("rosm edit"), "{err}");
    assert!(!err.contains("Exception"), "{err}");
    assert!(!marker.exists(), "the original was started");
    let logged = std::fs::read_to_string(&fallback_log).unwrap_or_default();
    assert!(logged.is_empty(), "fallback was logged: {logged}");
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn unported_render_is_refused_without_starting_the_original() {
    let _serial = serial();
    let dir = temp_dir("render");
    let exe = rosm_in(&dir);
    let bin = dir.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let log = dir.join("sh-args");
    write_exec(
        &bin.join("sh"),
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\nexit 42\n",
            log.display()
        ),
    );
    let fallback_log = dir.join("fallback.log");

    let output = Command::new(&exe)
        .args(["render", "input.osm", "out.png"])
        .env_clear()
        .env("PATH", &bin)
        .env("RUST_ANYTHING_FALLBACK_LOG", &fallback_log)
        .output()
        .unwrap();

    // There is no Java fallback any more: an unported JOSM command is refused.
    assert_eq!(output.status.code(), Some(1), "stderr: {}", stderr(&output));
    let err = stderr(&output);
    assert!(err.contains("not part of this build"), "{err}");
    assert!(!log.exists(), "the original was started");
    let logged = std::fs::read_to_string(&fallback_log).unwrap_or_default();
    assert!(logged.is_empty(), "fallback was logged: {logged}");
    std::fs::remove_dir_all(dir).ok();
}
