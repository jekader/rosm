//! Proves a copied `rosm-gui` is self-contained: the style artwork, including
//! the map cursor and the MapCSS POI icons, comes from the embedded table when
//! no `resources/images` tree exists next to the binary.
//!
//! Each case renders once from the source tree (where the external images are
//! found) and once from a scratch directory holding only a copy of the binary,
//! and requires the two PNGs to be byte-identical. A final run checks the
//! cursor debug line in the bare copy: the JOSM sprite is painted and no
//! system icon is requested.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::Mutex;

/// The software GPU is shared by concurrent renders, so the cases take turns.
static RENDER_LOCK: Mutex<()> = Mutex::new(());

/// One frame: a script and the fixture it was written for.
struct Case {
    name: &'static str,
    script: &'static str,
    fixture: &'static str,
}

fn cases() -> Vec<Case> {
    vec![
        // The map cursor scripts: node marker, draw crosshair plus join glyph,
        // and the dashed selection rectangle over empty space.
        Case {
            name: "cursor-select-node",
            script: "cursor-select-node.script",
            fixture: "crossingWays.osm",
        },
        Case {
            name: "cursor-draw-way",
            script: "cursor-draw-way.script",
            fixture: "crossingWays.osm",
        },
        Case {
            name: "cursor-select-empty",
            script: "cursor-select-empty.script",
            fixture: "crossingWays.osm",
        },
        // POI icons and a way label from the default MapCSS style.
        Case {
            name: "pois",
            script: "bare-copy-pois.script",
            fixture: "bare-copy-pois.osm",
        },
    ]
}

fn manifest() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

/// An empty scratch tree with only the built binary in `bare/`.
fn prepare() -> PathBuf {
    let root = std::env::temp_dir().join("rosm-bare-copy-test");
    let _ = std::fs::remove_dir_all(&root);
    for dir in ["bare", "home", "out", "empty-images"] {
        std::fs::create_dir_all(root.join(dir)).expect("create the scratch directory");
    }
    std::fs::copy(
        env!("CARGO_BIN_EXE_rosm-gui"),
        root.join("bare").join("rosm-gui"),
    )
    .expect("copy the GUI binary");
    root
}

/// Runs one headless screenshot with an isolated home and no ROSM overrides
/// from the developer environment.
fn render(
    root: &Path,
    binary: &Path,
    cwd: &Path,
    out: &Path,
    script: &str,
    fixture: &str,
    extra_args: &[&str],
    env: &[(&str, &str)],
) -> Output {
    let home = root.join("home");
    let mut command = Command::new(binary);
    command
        .current_dir(cwd)
        .arg("--screenshot")
        .arg(out)
        .arg("--size")
        .arg("800x600")
        .arg("--script")
        .arg(manifest().join("fixtures").join(script))
        .arg(manifest().join("fixtures").join(fixture))
        .args(extra_args)
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env("ROSM_CONFIG_FILE", home.join("config.toml"))
        .env("ROSM_SETTINGS_FILE", home.join("settings.toml"))
        .env(
            "TMPDIR",
            std::env::var_os("TMPDIR").unwrap_or_else(|| std::env::temp_dir().into()),
        )
        .env_remove("ROSM_STYLE_IMAGES")
        .env_remove("ROSM_MAP_CURSOR")
        .env_remove("ROSM_CURSOR_DEBUG")
        .env_remove("ROSM_QUIET_BANNER");
    for (key, value) in env {
        command.env(key, value);
    }
    let output = command.output().expect("start the GUI binary");
    assert!(
        output.status.success(),
        "{} failed ({}):\n{}\n{}",
        binary.display(),
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

#[test]
fn a_bare_copy_renders_the_same_frames_as_the_source_tree() {
    let _guard = RENDER_LOCK.lock().unwrap_or_else(|poison| poison.into_inner());
    let root = prepare();
    let source_binary = PathBuf::from(env!("CARGO_BIN_EXE_rosm-gui"));
    let bare_binary = root.join("bare").join("rosm-gui");
    // On the build machine the compile-time resources path still exists, so
    // pin the bare run to an empty override: it can only use the embedded
    // table. On another machine the copy would have no external tree at all.
    let empty_images = root.join("empty-images");
    let empty_images = empty_images.to_str().expect("a UTF-8 scratch path");
    let mut failures = Vec::new();
    for case in cases() {
        let source_out = root.join("out").join(format!("source-{}.png", case.name));
        let bare_out = root.join("out").join(format!("bare-{}.png", case.name));
        render(
            &root,
            &source_binary,
            manifest(),
            &source_out,
            case.script,
            case.fixture,
            &["--map-cursor", "custom"],
            &[],
        );
        render(
            &root,
            &bare_binary,
            root.join("bare").as_path(),
            &bare_out,
            case.script,
            case.fixture,
            &["--map-cursor", "custom"],
            &[("ROSM_STYLE_IMAGES", empty_images)],
        );
        let source = std::fs::read(&source_out).expect("read the source frame");
        let bare = std::fs::read(&bare_out).expect("read the bare frame");
        if source != bare {
            failures.push(format!(
                "{}: source {} bytes, bare copy {} bytes",
                case.name,
                source.len(),
                bare.len()
            ));
        } else {
            println!(
                "{}: byte-identical ({} bytes)",
                case.name,
                source.len()
            );
        }
    }
    assert!(
        failures.is_empty(),
        "the bare copy rendered different frames:\n{}",
        failures.join("\n")
    );
}

#[test]
fn the_bare_copy_paints_the_josm_cursor_with_no_system_icon() {
    let _guard = RENDER_LOCK.lock().unwrap_or_else(|poison| poison.into_inner());
    let root = prepare();
    let out = root.join("out").join("bare-cursor-debug.png");
    let empty_images = root.join("empty-images");
    let empty_images = empty_images.to_str().expect("a UTF-8 scratch path");
    let output = render(
        &root,
        &root.join("bare").join("rosm-gui"),
        root.join("bare").as_path(),
        &out,
        "cursor-select-empty.script",
        "crossingWays.osm",
        &[],
        &[
            ("ROSM_MAP_CURSOR", "custom"),
            ("ROSM_CURSOR_DEBUG", "1"),
            ("ROSM_STYLE_IMAGES", empty_images),
        ],
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let line = stdout
        .lines()
        .find(|line| line.starts_with("cursor-debug"))
        .unwrap_or_else(|| panic!("no cursor debug line in:\n{stdout}"));
    println!("{line}");
    assert!(line.contains("sprite=normal+selection"), "{line}");
    assert!(line.contains("painted=true"), "{line}");
    assert!(line.contains("icon=None"), "{line}");
}
