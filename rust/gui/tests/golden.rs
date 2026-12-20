//! Golden render regression suite.
//!
//! Every case drives the real `rosm-gui --screenshot` path headlessly: a
//! fixture file, a scripted view, a fixed size and an optional map style. The
//! resulting frame is compared against a committed golden PNG under
//! `tests/golden/` with two budgets:
//!
//! - the mean absolute difference per channel over the whole image, and
//! - the fraction of pixels whose largest channel difference exceeds a
//!   per-pixel threshold (a "differing pixel" budget).
//!
//! Both budgets and the per-pixel threshold can be overridden from the
//! environment (`ROSM_GOLDEN_MAX_MEAN`, `ROSM_GOLDEN_MAX_FRACTION`,
//! `ROSM_GOLDEN_PIXEL_THRESHOLD`). On a mismatch the actual frame and an
//! amplified diff image are written under `target/golden/`.
//!
//! Regenerate the goldens after a deliberate visual change with
//! `ROSM_GOLDEN_UPDATE=1 cargo test --test golden`, then review the image diff.
//!
//! The normal suite runs `golden_renders_match`. The slower
//! `golden_renders_are_deterministic` check (every case rendered twice and
//! compared byte for byte) is `#[ignore]`d; run it with
//! `cargo test --test golden -- --ignored`.

use std::path::Path;
use std::process::Command;
use std::sync::Mutex;

use image::{Rgba, RgbaImage};

/// The software GPU is shared by concurrent renders, so the two test
/// functions (which both spawn render processes) take turns.
static RENDER_LOCK: Mutex<()> = Mutex::new(());

/// How far a frame may drift from its golden before the case fails.
#[derive(Clone, Copy, Debug)]
struct Tolerance {
    /// Mean absolute difference per channel, 0..=255.
    max_mean: f64,
    /// Largest allowed fraction of differing pixels, 0..=1.
    max_fraction: f64,
    /// A pixel differs when its largest channel difference exceeds this.
    pixel_threshold: u8,
}

impl Tolerance {
    /// The strict default: the same machine renders byte-identical frames, so
    /// these budgets only absorb driver or anti-aliasing differences.
    fn strict() -> Self {
        Self {
            max_mean: 1.0,
            max_fraction: 0.005,
            pixel_threshold: 12,
        }
    }

    /// Applies the environment overrides on top of this tolerance.
    fn with_env(self) -> Self {
        Self {
            max_mean: env_f64("ROSM_GOLDEN_MAX_MEAN", self.max_mean),
            max_fraction: env_f64("ROSM_GOLDEN_MAX_FRACTION", self.max_fraction),
            pixel_threshold: env_u8("ROSM_GOLDEN_PIXEL_THRESHOLD", self.pixel_threshold),
        }
    }
}

/// One committed frame: what to open, how to drive it and how it must look.
struct Case {
    /// Golden file stem under `tests/golden/` and the actual file stem.
    name: &'static str,
    /// Fixture path relative to `rust/gui`.
    fixture: &'static str,
    /// Script stem under `fixtures/golden/`.
    script: &'static str,
    size: (u32, u32),
    /// Built-in style name or `.mapcss` path passed as `--style`.
    style: Option<&'static str>,
    tolerance: Tolerance,
}

fn cases() -> Vec<Case> {
    let strict = Tolerance::strict();
    vec![
        // The small Liechtenstein extract (a bbox cut of the 68 MB l.osm demo
        // file) at country, city and close zooms, so way decimation, area
        // fills, hatching and node LOD all appear.
        Case {
            name: "liechtenstein-country",
            fixture: "fixtures/liechtenstein.osm",
            script: "liechtenstein-country",
            size: (800, 600),
            // Exercises the style parameter: a low-zoom map in the Minimal style.
            style: Some("Minimal"),
            tolerance: strict,
        },
        Case {
            name: "liechtenstein-city",
            fixture: "fixtures/liechtenstein.osm",
            script: "liechtenstein-city",
            size: (800, 600),
            style: None,
            tolerance: strict,
        },
        Case {
            name: "liechtenstein-close",
            fixture: "fixtures/liechtenstein.osm",
            script: "liechtenstein-close",
            size: (800, 600),
            style: None,
            tolerance: strict,
        },
        // A downloaded extent on the active layer: the map hatches outside it.
        Case {
            name: "extent-hatched",
            fixture: "fixtures/crossingWays.osm",
            script: "extent-hatched",
            size: (800, 600),
            style: None,
            tolerance: strict,
        },
        // The validator dock after one fix, with Fix and "Fix all" actions left.
        Case {
            name: "validator-fix",
            fixture: "fixtures/validate-fix.osm",
            script: "validator-fix",
            size: (800, 600),
            style: None,
            tolerance: strict,
        },
        // The relation editor with a multipolygon selected and its members.
        Case {
            name: "relation-multipolygon",
            fixture: "fixtures/crossingWays.osm",
            script: "relation-multipolygon",
            size: (800, 600),
            style: None,
            tolerance: strict,
        },
        // The preset search's nested group tree with a preset form on top.
        Case {
            name: "preset-form",
            fixture: "fixtures/crossingWays.osm",
            script: "preset-form",
            size: (800, 600),
            style: None,
            tolerance: strict,
        },
        // The merge window for a way and a node the server disagrees about.
        Case {
            name: "conflict-window",
            fixture: "fixtures/crossingWays.osm",
            script: "conflict-window",
            size: (800, 600),
            style: None,
            tolerance: strict,
        },
        // The same merge window at the two desktop widths the layout must
        // survive: the action row wraps instead of clipping its buttons.
        Case {
            name: "conflict-window-1280",
            fixture: "fixtures/crossingWays.osm",
            script: "conflict-window",
            size: (1280, 800),
            style: None,
            tolerance: strict,
        },
        Case {
            name: "conflict-window-1024",
            fixture: "fixtures/crossingWays.osm",
            script: "conflict-window",
            size: (1024, 700),
            style: None,
            tolerance: strict,
        },
        // A GPX layer coloured by speed, its legend, layer info and profile.
        Case {
            name: "gpx-speed-profile",
            fixture: "fixtures/crossingWays.osm",
            script: "gpx-speed-profile",
            size: (800, 600),
            style: None,
            tolerance: strict,
        },
        // One map view in both pinned themes.
        Case {
            name: "theme-dark",
            fixture: "fixtures/crossingWays.osm",
            script: "theme-dark",
            size: (800, 600),
            style: None,
            tolerance: strict,
        },
        Case {
            name: "theme-light",
            fixture: "fixtures/crossingWays.osm",
            script: "theme-light",
            size: (800, 600),
            style: None,
            tolerance: strict,
        },
        // The interleaved stack: a GPX track above a data layer draws over it.
        Case {
            name: "layer-interleave",
            fixture: "fixtures/interleave.osm",
            script: "layer-interleave",
            size: (800, 600),
            style: None,
            tolerance: strict,
        },
        // The right dock with Tags and Relations side by side: each section's
        // title sits on its own background above its body.
        Case {
            name: "dock-sections",
            fixture: "fixtures/relation-memberships.osm",
            script: "dock-sections",
            size: (800, 600),
            style: None,
            tolerance: strict,
        },
        // Node marker polish: 5x5 unfilled/tagged/selected squares, a fixed
        // 16x16 POI icon, 7x7 multi-way squares and a red selected+multi-way.
        Case {
            name: "node-markers",
            fixture: "fixtures/node-markers.osm",
            script: "node-markers",
            size: (800, 600),
            style: None,
            tolerance: strict,
        },
        // The sharp southern tip of way 1038634111: the partial-fill band must
        // stay inside the landuse area instead of spilling past the corner.
        // The tight budget is deliberate; the old spill covered ~0.3% of the
        // frame while a correct render is byte-identical.
        Case {
            name: "landuse-sharp",
            fixture: "fixtures/landuse-sharp.osm",
            script: "landuse-sharp",
            size: (800, 600),
            style: None,
            tolerance: Tolerance {
                max_mean: 0.05,
                max_fraction: 0.0005,
                pixel_threshold: 12,
            },
        },
    ]
}

/// The measured difference between a golden and an actual frame.
struct Difference {
    mean: f64,
    differing: u64,
    fraction: f64,
}

impl Difference {
    fn within(&self, tolerance: Tolerance) -> bool {
        self.mean <= tolerance.max_mean && self.fraction <= tolerance.max_fraction
    }
}

#[test]
fn golden_renders_match() {
    let _guard = lock();
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let golden_dir = manifest.join("tests/golden");
    let work_dir = manifest.join("target/golden");
    let actual_dir = work_dir.join("actual");
    let diff_dir = work_dir.join("diff");
    std::fs::create_dir_all(&actual_dir).expect("create the actual output directory");
    let update = std::env::var_os("ROSM_GOLDEN_UPDATE").is_some_and(|value| value != "0");

    let mut failures = Vec::new();
    for case in cases() {
        let case = Case {
            tolerance: case.tolerance.with_env(),
            ..case
        };
        let actual_path = actual_dir.join(format!("{}.png", case.name));
        if let Err(error) = render(&case, manifest, &actual_path) {
            failures.push(format!("{}: {error}", case.name));
            continue;
        }
        let golden_path = golden_dir.join(format!("{}.png", case.name));
        if update {
            if let Err(error) = copy_into_place(&actual_path, &golden_path) {
                failures.push(format!("{}: could not update the golden: {error}", case.name));
            }
            continue;
        }
        let golden = match image::open(&golden_path) {
            Ok(golden) => golden.to_rgba8(),
            Err(error) => {
                failures.push(format!(
                    "{}: no readable golden at {} ({error}); run with ROSM_GOLDEN_UPDATE=1 to create it",
                    case.name,
                    golden_path.display()
                ));
                continue;
            }
        };
        let actual = match image::open(&actual_path) {
            Ok(actual) => actual.to_rgba8(),
            Err(error) => {
                failures.push(format!("{}: the rendered frame did not decode: {error}", case.name));
                continue;
            }
        };
        let Some(difference) = measure(&golden, &actual, case.tolerance.pixel_threshold) else {
            failures.push(format!(
                "{}: size changed, golden {}x{} but actual {}x{}",
                case.name,
                golden.width(),
                golden.height(),
                actual.width(),
                actual.height()
            ));
            continue;
        };
        if difference.within(case.tolerance) {
            continue;
        }
        let diff_path = diff_dir.join(format!("{}.png", case.name));
        let _ = write_diff(&golden, &actual, case.tolerance.pixel_threshold, &diff_path);
        failures.push(format!(
            "{}: mean {:.3} (budget {:.3}), differing {} pixels / {:.3}% (budget {:.3}%); actual {} diff {}",
            case.name,
            difference.mean,
            case.tolerance.max_mean,
            difference.differing,
            difference.fraction * 100.0,
            case.tolerance.max_fraction * 100.0,
            actual_path.display(),
            diff_path.display()
        ));
    }

    assert!(
        failures.is_empty(),
        "golden render regression(s):\n{}",
        failures.join("\n")
    );
}

/// Renders every case twice and requires the two PNGs to be byte-identical.
/// This is the determinism proof for the suite; it is slow, so it is ignored
/// by default. Run it with `cargo test --test golden -- --ignored`.
#[test]
#[ignore = "renders every golden case twice; run explicitly with --ignored"]
fn golden_renders_are_deterministic() {
    let _guard = lock();
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let work_dir = manifest.join("target/golden/determinism");
    std::fs::create_dir_all(&work_dir).expect("create the determinism directory");

    let mut failures = Vec::new();
    for case in cases() {
        let first = work_dir.join(format!("{}-1.png", case.name));
        let second = work_dir.join(format!("{}-2.png", case.name));
        if let Err(error) = render(&case, manifest, &first) {
            failures.push(format!("{}: first render failed: {error}", case.name));
            continue;
        }
        if let Err(error) = render(&case, manifest, &second) {
            failures.push(format!("{}: second render failed: {error}", case.name));
            continue;
        }
        let (Ok(a), Ok(b)) = (image::open(&first), image::open(&second)) else {
            failures.push(format!("{}: a render did not decode", case.name));
            continue;
        };
        let (a, b) = (a.to_rgba8(), b.to_rgba8());
        if a.as_raw() == b.as_raw() {
            continue;
        }
        let difference = measure(&a, &b, 0);
        failures.push(match difference {
            Some(difference) => format!(
                "{}: two renders differ, mean {:.3}, {:.3}% of pixels",
                case.name,
                difference.mean,
                difference.fraction * 100.0
            ),
            None => format!("{}: two renders have different sizes", case.name),
        });
    }
    assert!(
        failures.is_empty(),
        "non-deterministic render(s):\n{}",
        failures.join("\n")
    );
}

fn lock() -> std::sync::MutexGuard<'static, ()> {
    RENDER_LOCK.lock().unwrap_or_else(|poison| poison.into_inner())
}

/// Runs the real screenshot CLI for one case into `out`.
fn render(case: &Case, manifest: &Path, out: &Path) -> Result<(), String> {
    if let Some(parent) = out.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    // A fresh, isolated home per case: no user config, session or autosave
    // file may leak into the frame, and one case cannot affect the next.
    let home = manifest.join("target/golden/home").join(case.name);
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).map_err(|error| error.to_string())?;

    let mut command = Command::new(env!("CARGO_BIN_EXE_rosm-gui"));
    command
        .current_dir(manifest)
        .arg("--screenshot")
        .arg(out)
        .arg("--size")
        .arg(format!("{}x{}", case.size.0, case.size.1))
        .arg("--script")
        .arg(manifest.join("fixtures/golden").join(format!("{}.script", case.script)));
    if let Some(style) = case.style {
        command.arg("--style").arg(style);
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

    let output = command
        .output()
        .map_err(|error| format!("could not start the GUI binary: {error}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        return Err(format!(
            "the screenshot run failed ({}):\n{stdout}{stderr}",
            output.status
        ));
    }
    if !out.exists() {
        return Err(format!("the screenshot run wrote no file at {}", out.display()));
    }
    Ok(())
}

fn copy_into_place(from: &Path, to: &Path) -> Result<(), String> {
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    std::fs::copy(from, to).map(|_| ()).map_err(|error| error.to_string())
}

/// Compares two frames of equal size, returning `None` on a size mismatch.
fn measure(golden: &RgbaImage, actual: &RgbaImage, threshold: u8) -> Option<Difference> {
    if golden.dimensions() != actual.dimensions() {
        return None;
    }
    let mut sum = 0u64;
    let mut differing = 0u64;
    for (golden, actual) in golden.pixels().zip(actual.pixels()) {
        let mut largest = 0u8;
        for channel in 0..4 {
            let delta = golden[channel].abs_diff(actual[channel]);
            sum += u64::from(delta);
            largest = largest.max(delta);
        }
        if largest > threshold {
            differing += 1;
        }
    }
    let pixels = u64::from(golden.width()) * u64::from(golden.height());
    Some(Difference {
        mean: sum as f64 / (pixels * 4) as f64,
        differing,
        fraction: differing as f64 / pixels.max(1) as f64,
    })
}

/// Writes a reviewable diff: the golden dimmed to grey, differing pixels red.
fn write_diff(
    golden: &RgbaImage,
    actual: &RgbaImage,
    threshold: u8,
    path: &Path,
) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    let mut diff = RgbaImage::new(golden.width(), golden.height());
    for (x, y, golden) in golden.enumerate_pixels() {
        let actual = actual.get_pixel(x, y);
        let largest = (0..4)
            .map(|channel| golden[channel].abs_diff(actual[channel]))
            .max()
            .unwrap_or(0);
        if largest > threshold {
            diff.put_pixel(x, y, Rgba([255, 0, 0, 255]));
        } else {
            let grey = (u32::from(golden[0]) + u32::from(golden[1]) + u32::from(golden[2])) / 5;
            let grey = (grey + 25).min(255) as u8;
            diff.put_pixel(x, y, Rgba([grey, grey, grey, 255]));
        }
    }
    diff.save(path).map_err(|error| error.to_string())
}

fn env_f64(name: &str, default: f64) -> f64 {
    match std::env::var(name) {
        Ok(value) => value
            .parse()
            .unwrap_or_else(|_| panic!("{name} is not a number: {value:?}")),
        Err(_) => default,
    }
}

fn env_u8(name: &str, default: u8) -> u8 {
    match std::env::var(name) {
        Ok(value) => value
            .parse()
            .unwrap_or_else(|_| panic!("{name} is not a 0..=255 number: {value:?}")),
        Err(_) => default,
    }
}
