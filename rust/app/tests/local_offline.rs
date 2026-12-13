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
fn compressed_inputs_open_by_content_and_gz_output_round_trips() {
    let dir = temp_dir("compressed");
    // The same OSM document as gzip and bzip2 members, written with the
    // wrong extensions on purpose: the magic bytes, not the name, decide.
    const GZ_HEX: &str = "1f8b0800000000000203b3c92fce55284b2d2acecccfb35537d03353b7b3c9cb4f4955c84cb155375457c8492c81d0206923757d3b1b7da00e3b008765e47e37000000";
    const BZ_HEX: &str = "425a683931415926535981460e4b00000b19804081f10726279d00200054500188d34d1a0954f486ca794d34647a96a1da8d00ef58407e74f2ff52f5b631969cca086c750adac7b2a307c5dc914e142420518392c0";
    let write_hex = |name: &str, hex: &str| {
        let bytes: Vec<u8> = (0..hex.len())
            .step_by(2)
            .map(|index| u8::from_str_radix(&hex[index..index + 2], 16).unwrap())
            .collect();
        let path = dir.join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    };
    let gz = write_hex("gzipped.osm", GZ_HEX);
    let bz = write_hex("bzipped.osm", BZ_HEX);
    let script = dir.join("script.txt");
    std::fs::write(&script, "").unwrap();

    for input in [&gz, &bz] {
        let output = dir.join(format!(
            "{}.out.osm",
            input.file_stem().unwrap().to_string_lossy()
        ));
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
        assert!(text.contains("node id='1'"), "{text}");
        assert!(text.contains("lat='1.0' lon='2.0'"), "{text}");
    }

    // `validate` takes the same compressed input through the same reader.
    let geojson = dir.join("out.geojson");
    let result = rosm(&[
        "validate",
        "-i",
        gz.to_str().unwrap(),
        "-o",
        geojson.to_str().unwrap(),
    ]);
    assert!(result.status.success(), "stderr: {}", stderr(&result));
    assert!(
        std::fs::read_to_string(&geojson)
            .unwrap()
            .contains("FeatureCollection")
    );

    // Saving under a .gz name writes a gzip member that the same command
    // reads back to the identical plain document.
    let plain = dir.join("plain.osm");
    std::fs::write(&plain, "<osm version='0.6'><node id='7' lat='3' lon='4'/></osm>").unwrap();
    let packed = dir.join("packed.osm.gz");
    let packed_out = dir.join("packed.out.osm");
    let plain_out = dir.join("plain.out.osm");
    for (input, output) in [(&plain, &plain_out), (&plain, &packed), (&packed, &packed_out)] {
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
    }
    assert_eq!(
        std::fs::read_to_string(&packed_out).unwrap(),
        std::fs::read_to_string(&plain_out).unwrap()
    );
    assert_eq!(std::fs::read(&packed).unwrap()[..2], [0x1f, 0x8b]);

    // A truncated gzip file is a clear error naming the file, never a panic.
    let broken = dir.join("broken.osm.gz");
    let bytes = std::fs::read(&packed).unwrap();
    std::fs::write(&broken, &bytes[..bytes.len() / 2]).unwrap();
    let result = rosm(&[
        "edit",
        "-i",
        broken.to_str().unwrap(),
        "-s",
        script.to_str().unwrap(),
        "-o",
        dir.join("bad.osm").to_str().unwrap(),
    ]);
    assert!(!result.status.success());
    let text = stderr(&result);
    assert!(text.contains("broken.osm.gz"), "{text}");
    assert!(!text.to_lowercase().contains("panic"), "{text}");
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
fn validate_exit_codes_and_output_paths() {
    let dir = temp_dir("validate-paths");
    let input = dir.join("in.osm");
    std::fs::write(
        &input,
        "<osm version='0.6'><node id='1' lat='1' lon='2'><tag k='name' v='A'/></node></osm>",
    )
    .unwrap();

    // Without -o the default name (input with the extension replaced) is used.
    let result = rosm(&["validate", "-i", input.to_str().unwrap()]);
    assert!(result.status.success(), "stdout: {}", stdout(&result));
    let default_output = dir.join("in.geojson");
    assert!(default_output.is_file(), "default output was not written");

    // With -o only the requested file is written.
    let explicit = dir.join("explicit.geojson");
    std::fs::remove_file(&default_output).unwrap();
    let result = rosm(&[
        "validate",
        "-i",
        input.to_str().unwrap(),
        "-o",
        explicit.to_str().unwrap(),
    ]);
    assert!(result.status.success(), "stdout: {}", stdout(&result));
    assert!(explicit.is_file(), "explicit output was not written");
    assert!(
        !default_output.exists(),
        "-o must suppress the default output name"
    );

    // A missing input exits non-zero with a message and writes nothing.
    let missing_output = dir.join("missing.geojson");
    let result = rosm(&[
        "validate",
        "-i",
        dir.join("missing.osm").to_str().unwrap(),
        "-o",
        missing_output.to_str().unwrap(),
    ]);
    assert_eq!(result.status.code(), Some(1), "stdout: {}", stdout(&result));
    assert!(stdout(&result).contains("Could not load input file"));
    assert!(!missing_output.exists(), "no output on an unreadable input");

    // An unwritable output path exits non-zero with a message.
    let result = rosm(&[
        "validate",
        "-i",
        input.to_str().unwrap(),
        "-o",
        dir.join("no-such-dir/out.geojson").to_str().unwrap(),
    ]);
    assert_eq!(result.status.code(), Some(1), "stdout: {}", stdout(&result));
    assert!(stdout(&result).contains("Could not write output file"));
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
