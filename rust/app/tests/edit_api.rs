//! CLI-level integration tests for `rosm edit --download` / `--upload`, against the shared
//! mock OSM API server from the editor core's test support.

#[path = "../../rosm-core/tests/support/mock.rs"]
mod mock;

use std::path::PathBuf;
use std::process::{Command, Output};

use mock::{MockResponse, MockServer};

/// Runs the `rosm` binary with a clean API environment.
fn edit(args: &[&str], envs: &[(&str, &str)]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_rosm"));
    command.args(args);
    for name in [
        "ROSM_OSM_TOKEN",
        "ROSM_OSM_TOKEN_FILE",
        "ROSM_OSM_API_URL",
        "RUST_ANYTHING_UNIT_EDIT",
        "RUST_ANYTHING_MODE",
    ] {
        command.env_remove(name);
    }
    for (key, value) in envs {
        command.env(key, value);
    }
    command.output().expect("run rosm")
}

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("rosm-app-edit-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

const MAP: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<osm version="0.6" generator="openstreetmap-website">
  <node id="1" version="1" lat="1.1" lon="2.1"><tag k="name" v="A"/></node>
  <node id="2" version="1" lat="1.2" lon="2.2"/>
  <way id="3" version="1"><nd ref="1"/><nd ref="2"/><tag k="highway" v="path"/></way>
</osm>"#;

#[test]
fn download_writes_the_map_to_the_output_file() {
    let server = MockServer::start(vec![MockResponse::xml(MAP)]);
    let dir = temp_dir("download");
    let output = dir.join("out.osm");
    let result = edit(
        &[
            "edit",
            "--download",
            "1,2,1.5,2.5",
            "--output",
            output.to_str().unwrap(),
        ],
        &[("ROSM_OSM_API_URL", server.url())],
    );
    assert!(result.status.success(), "stderr: {}", stderr(&result));
    let text = std::fs::read_to_string(&output).unwrap();
    assert!(text.contains("<node id='1'"), "{text}");
    assert!(text.contains("<way id='3'"), "{text}");
    assert_eq!(server.requests()[0].path, "/api/0.6/map?bbox=2,1,2.5,1.5");
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn download_url_fetches_a_full_map_url() {
    let server = MockServer::start(vec![MockResponse::xml(MAP)]);
    let dir = temp_dir("download-url");
    let output = dir.join("out.osm");
    let url = format!("{}/0.6/map?bbox=2,1,2.5,1.5", server.url());
    let result = edit(
        &[
            "edit",
            "--download-url",
            &url,
            "--output",
            output.to_str().unwrap(),
        ],
        &[("ROSM_OSM_API_URL", server.url())],
    );
    assert!(result.status.success(), "stderr: {}", stderr(&result));
    assert!(
        std::fs::read_to_string(&output)
            .unwrap()
            .contains("<node id='1'")
    );
    assert_eq!(server.requests()[0].path, "/api/0.6/map?bbox=2,1,2.5,1.5");
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn download_url_fetches_an_object_url() {
    let object = r#"<?xml version="1.0" encoding="UTF-8"?>
<osm version="0.6" generator="openstreetmap-website">
  <node id="1" version="3" lat="1.1" lon="2.1"><tag k="name" v="A"/></node>
</osm>"#;
    let server = MockServer::start(vec![MockResponse::xml(object)]);
    let dir = temp_dir("download-object");
    let output = dir.join("out.osm");
    let url = format!("{}/0.6/node/1", server.url());
    let result = edit(
        &[
            "edit",
            "--download-url",
            &url,
            "--output",
            output.to_str().unwrap(),
        ],
        &[("ROSM_OSM_API_URL", server.url())],
    );
    assert!(result.status.success(), "stderr: {}", stderr(&result));
    let text = std::fs::read_to_string(&output).unwrap();
    assert!(text.contains("<node id='1'"), "{text}");
    assert_eq!(server.requests()[0].path, "/api/0.6/node/1");
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn upload_applies_the_server_answer_and_saves_it() {
    let diff = r#"<diffResult version="0.6" generator="openstreetmap-website">
  <node old_id="-1" new_id="101" new_version="1"/>
</diffResult>"#;
    let server = MockServer::start(vec![
        MockResponse::ok("12345"),
        MockResponse::xml(diff),
        MockResponse::ok(""),
    ]);
    let dir = temp_dir("upload");
    let input = dir.join("in.osm");
    std::fs::write(
        &input,
        "<osm version='0.6'><node id='-1' action='modify' lat='1' lon='2'/></osm>",
    )
    .unwrap();
    let output = dir.join("out.osm");
    let result = edit(
        &[
            "edit",
            "--upload",
            "--input",
            input.to_str().unwrap(),
            "--output",
            output.to_str().unwrap(),
            "--changeset-tag",
            "comment=survey",
        ],
        &[
            ("ROSM_OSM_API_URL", server.url()),
            ("ROSM_OSM_TOKEN", "test-token"),
        ],
    );
    assert!(result.status.success(), "stderr: {}", stderr(&result));
    let text = std::fs::read_to_string(&output).unwrap();
    assert!(text.contains("id='101'"), "{text}");
    assert!(text.contains("version='1'"), "{text}");

    let requests = server.requests();
    assert_eq!(requests.len(), 3);
    assert!(requests[0].body.contains("<tag k='comment' v='survey' />"));
    assert_eq!(
        requests[0].header("authorization"),
        Some("Bearer test-token")
    );
    assert!(requests[1].body.contains("<node id='-1' changeset='12345'"));
    assert_eq!(requests[2].path, "/api/0.6/changeset/12345/close");
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn conflict_prints_a_summary_and_writes_nothing() {
    let body = r#"<diffResult version="0.6" generator="openstreetmap-website">
  <node old_id="5" new_version="2"/>
</diffResult>"#;
    let server = MockServer::start(vec![
        MockResponse::ok("12345"),
        MockResponse::status(409, body),
        MockResponse::ok(""),
    ]);
    let dir = temp_dir("conflict");
    let input = dir.join("in.osm");
    std::fs::write(
        &input,
        "<osm version='0.6'><node id='5' version='1' action='modify' lat='1' lon='2'/></osm>",
    )
    .unwrap();
    let output = dir.join("out.osm");
    let result = edit(
        &[
            "edit",
            "--upload",
            "--input",
            input.to_str().unwrap(),
            "--output",
            output.to_str().unwrap(),
        ],
        &[
            ("ROSM_OSM_API_URL", server.url()),
            ("ROSM_OSM_TOKEN", "test-token"),
        ],
    );
    assert_eq!(result.status.code(), Some(3), "stderr: {}", stderr(&result));
    let text = stderr(&result);
    assert!(text.contains("upload conflict (409)"), "{text}");
    assert!(
        text.contains("node 5: version mismatch (local 1, server 2)"),
        "{text}"
    );
    assert!(text.contains("nothing was applied"), "{text}");
    assert!(
        !output.exists(),
        "a conflict must not write the output file"
    );
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn download_ignores_an_unreadable_token_file() {
    let server = MockServer::start(vec![MockResponse::xml(MAP)]);
    let dir = temp_dir("download-bad-token-file");
    let output = dir.join("out.osm");
    let result = edit(
        &[
            "edit",
            "--download",
            "1,2,1.5,2.5",
            "--output",
            output.to_str().unwrap(),
        ],
        &[
            ("ROSM_OSM_API_URL", server.url()),
            ("ROSM_OSM_TOKEN_FILE", "/nonexistent/rosm-token"),
        ],
    );
    assert!(result.status.success(), "stderr: {}", stderr(&result));
    assert!(
        stderr(&result).contains("ignoring OSM API token for download"),
        "{}",
        stderr(&result)
    );
    assert!(
        std::fs::read_to_string(&output)
            .unwrap()
            .contains("<node id='1'")
    );
    assert_eq!(server.requests().len(), 1);
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn upload_without_a_token_is_a_clear_error_not_a_panic() {
    let dir = temp_dir("no-token");
    let input = dir.join("in.osm");
    std::fs::write(
        &input,
        "<osm version='0.6'><node id='-1' action='modify' lat='1' lon='2'/></osm>",
    )
    .unwrap();
    let result = edit(
        &["edit", "--upload", "--input", input.to_str().unwrap()],
        &[],
    );
    assert_eq!(result.status.code(), Some(1));
    let text = stderr(&result);
    assert!(text.contains("OSM API token is missing"), "{text}");
    assert!(text.contains("--upload"), "{text}");
    assert!(text.contains("local editing"), "{text}");
    assert!(text.contains("ROSM_OSM_TOKEN"), "{text}");
    assert!(!text.contains("panicked"), "{text}");
    std::fs::remove_dir_all(dir).ok();
}
