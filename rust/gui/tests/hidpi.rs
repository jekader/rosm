//! HiDPI screenshot gate.
//!
//! The same three windows as the feature evidence (the main shell, the Add
//! imagery picker and the composed map cursor) are rendered through the real
//! `--screenshot --pixels-per-point` path at 1.5x and 2x, with
//! `--check-layout`. A fractional scale is where fixed-pixel assumptions show
//! up: text that no longer fits its row, a cursor that stays 32 device pixels
//! instead of 32 logical points, or a map/dock split that ignores the scale.
//!
//! The physical target stays `1280 * ppp` by `800 * ppp`, so every case has
//! the same 1280x800 logical layout and only the pixel density changes. The
//! frames are written under `target/hidpi/<ppp>/` for review.

use std::path::PathBuf;
use std::process::Command;

struct Case {
    name: &'static str,
    fixture: &'static str,
    script: Option<&'static str>,
}

fn cases() -> Vec<Case> {
    vec![
        Case {
            name: "main-window",
            fixture: "fixtures/crossingWays.osm",
            script: None,
        },
        Case {
            name: "imagery-picker",
            fixture: "fixtures/crossingWays.osm",
            script: Some("fixtures/imagery-picker.script"),
        },
        Case {
            name: "map-cursor",
            fixture: "fixtures/crossingWays.osm",
            script: Some("fixtures/cursor-select-node.script"),
        },
        // The tile-info overlay and the tile-bounds grid are map overlays with
        // their own font and dash sizes; a fractional scale is where they can
        // drift from the imagery.
        Case {
            name: "tile-info",
            fixture: "fixtures/crossingWays.osm",
            script: Some("fixtures/tile-info.script"),
        },
        Case {
            name: "tile-bounds",
            fixture: "fixtures/crossingWays.osm",
            script: Some("fixtures/tile-bounds.script"),
        },
    ]
}

#[test]
fn hidpi_screenshots_have_no_layout_problems() {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let binary = env!("CARGO_BIN_EXE_rosm-gui");
    // 1.25 is the common Plasma fractional scale; 1.5 and 2.0 are the two
    // documented HiDPI evidence cases.
    for ppp in [1.25f32, 1.5, 2.0] {
        let size = (
            (1280.0 * ppp).round() as u32,
            (800.0 * ppp).round() as u32,
        );
        for case in cases() {
            let out_dir = manifest.join("target/hidpi").join(format!("{ppp}"));
            std::fs::create_dir_all(&out_dir).expect("create the HiDPI output directory");
            let out = out_dir.join(format!("{}.png", case.name));
            let home = manifest
                .join("target/hidpi/home")
                .join(format!("{ppp}-{}", case.name));
            let _ = std::fs::remove_dir_all(&home);
            std::fs::create_dir_all(&home).expect("create the isolated home");

            let mut command = Command::new(binary);
            command
                .current_dir(&manifest)
                .arg("--screenshot")
                .arg(&out)
                .arg("--size")
                .arg(format!("{}x{}", size.0, size.1))
                .arg("--pixels-per-point")
                .arg(format!("{ppp}"))
                .arg("--check-layout");
            if let Some(script) = case.script {
                command.arg("--script").arg(manifest.join(script));
            }
            command.arg(manifest.join(case.fixture));
            command
                .env("HOME", &home)
                .env("XDG_CONFIG_HOME", home.join(".config"))
                .env("ROSM_CONFIG_FILE", home.join("config.toml"))
                .env("ROSM_SETTINGS_FILE", home.join("settings.toml"))
                .env(
                    "TMPDIR",
                    std::env::var_os("TMPDIR").unwrap_or_else(|| std::env::temp_dir().into()),
                );

            let output = command.output().expect("start the GUI binary");
            let stdout = String::from_utf8_lossy(&output.stdout);
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(
                output.status.success(),
                "{} at {ppp}x failed ({}):\n{stdout}{stderr}",
                case.name,
                output.status
            );
            let image = image::open(&out)
                .unwrap_or_else(|error| panic!("{} at {ppp}x did not decode: {error}", case.name))
                .to_rgba8();
            assert_eq!(
                image.dimensions(),
                size,
                "{} at {ppp}x kept its physical size",
                case.name
            );
            let colours: std::collections::HashSet<[u8; 4]> =
                image.pixels().map(|pixel| pixel.0).collect();
            assert!(
                colours.len() > 50,
                "{} at {ppp}x rendered almost nothing: {} colours",
                case.name,
                colours.len()
            );
        }
    }
}
