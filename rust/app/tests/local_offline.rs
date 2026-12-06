//! Offline guarantee: purely local commands run with no token configured and must not
//! read the token file or touch the network.
//!
//! Every command here gets `ROSM_OSM_TOKEN` unset, `ROSM_OSM_TOKEN_FILE` pointing at a
//! file that does not exist, and `ROSM_OSM_API_URL` pointing at a closed port. Any
//! accidental token read or HTTP request fails the test instead of silently passing.

use std::path::PathBuf;
use std::process::{Command, Output};

fn rosm(args: &[&str]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_rosm"));
    command.args(args);
    for name in [
        "ROSM_OSM_TOKEN",
        "ROSM_OSM_TOKEN_FILE",
        "ROSM_OSM_API_URL",
        "RUST_ANYTHING_UNIT_EDIT",
        "RUST_ANYTHING_UNIT_VALIDATE",
        "RUST_ANYTHING_UNIT_PROJECT",
        "RUST_ANYTHING_MODE",
    ] {
        command.env_remove(name);
    }
    // Deliberately unusable token configuration: local commands must ignore it.
    command.env("ROSM_OSM_TOKEN_FILE", "/nonexistent/rosm-token");
    // A closed port: an accidental request fails instead of reaching a real server.
    command.env("ROSM_OSM_API_URL", "http://127.0.0.1:9/api");
    command.output().expect("run rosm")
}

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("rosm-local-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[test]
fn edit_script_mode_and_save_run_without_a_token_or_network() {
    let dir = temp_dir("edit-script");
    let input = dir.join("in.osm");
    std::fs::write(&input, "<osm><node id='1' lat='1' lon='2'/></osm>").unwrap();
    let script = dir.join("script.txt");
    let saved = dir.join("saved.osm");
    std::fs::write(
        &script,
        format!("move_node n1 3 4\nsave {}\n", saved.display()),
    )
    .unwrap();
    let output = dir.join("out.osm");

    let result = rosm(&[
        "edit",
        "-i",
        input.to_str().unwrap(),
        "-s",
        script.to_str().unwrap(),
        "-o",
        output.to_str().unwrap(),
    ]);

    assert!(result.status.success(), "stderr: {}", stderr(&result));
    let text = std::fs::read_to_string(&output).unwrap();
    assert!(text.contains("lat='3.0' lon='4.0'"), "{text}");
    let saved_text = std::fs::read_to_string(&saved).unwrap();
    assert!(saved_text.contains("lat='3.0' lon='4.0'"), "{saved_text}");
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn validate_runs_without_a_token_or_network() {
    let dir = temp_dir("validate");
    let input = dir.join("in.osm");
    std::fs::write(
        &input,
        "<osm version='0.6'><node id='1' lat='1' lon='2'><tag k='name' v='A'/></node></osm>",
    )
    .unwrap();
    let output = dir.join("out.geojson");

    let result = rosm(&[
        "validate",
        "-i",
        input.to_str().unwrap(),
        "-o",
        output.to_str().unwrap(),
    ]);

    assert!(result.status.success(), "stderr: {}", stderr(&result));
    let text = std::fs::read_to_string(&output).unwrap();
    assert!(text.contains("\"FeatureCollection\""), "{text}");
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn project_runs_without_a_token_or_network() {
    let dir = temp_dir("project");
    let input = dir.join("coords.txt");
    std::fs::write(&input, "2.0 1.0\n").unwrap();

    let result = rosm(&[
        "project",
        "+init=epsg:4326",
        "+to",
        "+init=epsg:3857",
        input.to_str().unwrap(),
    ]);

    assert!(result.status.success(), "stderr: {}", stderr(&result));
    let text = stdout(&result);
    assert_eq!(text.split_whitespace().count(), 2, "{text}");
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn help_and_version_run_without_a_token_or_network() {
    for args in [
        &["--help"][..],
        &["--version"],
        &["edit", "--help"],
        &["validate", "--help"],
        &["project", "--help"],
    ] {
        let result = rosm(args);
        assert!(
            result.status.success(),
            "{args:?} stderr: {}",
            stderr(&result)
        );
        assert!(!stdout(&result).is_empty(), "{args:?} printed no help");
    }
}

#[test]
fn edit_help_documents_which_modes_need_the_network_and_a_token() {
    let result = rosm(&["edit", "--help"]);
    assert!(result.status.success(), "stderr: {}", stderr(&result));
    let text = stdout(&result);
    assert!(text.contains("no network, no token"), "{text}");
    assert!(text.contains("--download"), "{text}");
    assert!(text.contains("--upload"), "{text}");
    assert!(text.contains("needs a token"), "{text}");
}

#[test]
fn edit_usage_points_out_that_local_editing_needs_no_token() {
    let result = rosm(&["edit"]);
    assert_eq!(result.status.code(), Some(2));
    let text = stderr(&result);
    assert!(text.contains("local editing"), "{text}");
    assert!(text.contains("no network and no token"), "{text}");
}
