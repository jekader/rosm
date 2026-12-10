//! Reproducible performance harness for the GUI data path.
//!
//! `rosm-gui --bench-perf` measures the phases a country extract goes through:
//! PBF/XML parsing, the in-memory app/dataset build, one full validator run and
//! the headless map render at two zoom levels. The render phase reuses the
//! `--bench-frames` renderer, so the numbers include UI layout, map painting,
//! egui tessellation and the GPU pass.
//!
//! Every number is wall time on the machine that runs it; the peak RSS comes
//! from `/proc/self/status` (`VmHWM`) on Linux. Run it from `rust/gui` with
//! `CARGO_PROFILE_DEV_DEBUG=0` and a warmed target directory, and put the
//! output in `rust/PERFORMANCE.md` next to the machine context.

use std::error::Error;
use std::path::Path;
use std::time::{Duration, Instant};

use egui::{Pos2, Rect, Vec2};

use crate::app::{RosmApp, read_osm_file};
use crate::map::data_bounds;
use crate::screenshot::bench_frames;

/// Runs the GUI validator path once and writes every finding as one TSV line
/// (`test \t severity \t primitives \t message \t description`), sorted
/// canonically. This is the ROSM side of `rust/validator-parity/run.sh`.
pub fn validate_dump(path: &Path, out: &Path) -> Result<(), Box<dyn Error>> {
    let data = read_osm_file(path)?;
    let mut app = RosmApp::new(data);
    app.run_validator();
    let mut rows: Vec<String> = app
        .validator
        .errors
        .iter()
        .map(|error| {
            let mut primitives: Vec<String> = error
                .primitives
                .iter()
                .map(|primitive| match primitive {
                    rosm_core::validation::Primitive::Node(id) => format!("n{id}"),
                    rosm_core::validation::Primitive::Way(id) => format!("w{id}"),
                    rosm_core::validation::Primitive::Relation(id) => format!("r{id}"),
                })
                .collect();
            primitives.sort();
            let clean = |value: &str| {
                value
                    .replace('\t', " ")
                    .replace('\n', " ")
                    .replace('\r', " ")
            };
            format!(
                "{}\t{}\t{}\t{}\t{}",
                error.test,
                error.severity.label(),
                primitives.join(","),
                clean(&error.message),
                clean(error.description.as_deref().unwrap_or(""))
            )
        })
        .collect();
    rows.sort();
    // The machine-readable dump is the output; do not pollute it with logs.
    let mut text = rows.join("\n");
    if !text.is_empty() {
        text.push('\n');
    }
    std::fs::write(out, text)?;
    eprintln!(
        "wrote {} findings to {}",
        app.validator.errors.len(),
        out.display()
    );
    Ok(())
}

/// How many times to repeat the non-render phases and how many frames each
/// render pass draws.
#[derive(Clone, Copy, Debug)]
pub struct PerfOptions {
    pub repeats: usize,
    pub frames: usize,
    pub size: (u32, u32),
    /// Run the full validator phase. Skipping it is useful while iterating on
    /// the render path or on a machine where one validator run is very slow.
    pub validate: bool,
}

impl Default for PerfOptions {
    fn default() -> Self {
        Self {
            repeats: 3,
            frames: 10,
            size: (1280, 800),
            validate: true,
        }
    }
}

/// Peak resident set size of this process in bytes, when the platform exposes
/// it. This is a high-water mark for the whole run, not a per-phase figure.
pub fn peak_rss_bytes() -> Option<u64> {
    #[cfg(target_os = "linux")]
    {
        let status = std::fs::read_to_string("/proc/self/status").ok()?;
        for line in status.lines() {
            if let Some(value) = line.strip_prefix("VmHWM:") {
                let kilobytes: u64 = value.split_whitespace().next()?.parse().ok()?;
                return Some(kilobytes * 1024);
            }
        }
        None
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

fn median(mut samples: Vec<Duration>) -> Duration {
    samples.sort_unstable();
    samples[samples.len() / 2]
}

fn millis(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1000.0
}

fn mebibytes(bytes: u64) -> f64 {
    bytes as f64 / (1024.0 * 1024.0)
}

fn rss_label() -> String {
    peak_rss_bytes().map_or_else(
        || "n/a".to_owned(),
        |bytes| format!("{:.1} MiB", mebibytes(bytes)),
    )
}

fn print_phase(name: &str, label: &str, wall: Duration, note: &str) {
    println!(
        "phase {name:<14} {label:<8} wall {:9.1} ms  rss_peak {:>10}  {note}",
        millis(wall),
        rss_label()
    );
}

/// Runs the whole harness and prints one line per phase.
pub fn run(path: &Path, options: PerfOptions) -> Result<(), Box<dyn Error>> {
    let total_start = Instant::now();
    let file_size = std::fs::metadata(path)?.len();
    println!(
        "rosm-gui perf harness: {} ({:.2} MiB), repeats {}, frames {}, size {}x{}",
        path.display(),
        mebibytes(file_size),
        options.repeats,
        options.frames,
        options.size.0,
        options.size.1,
    );
    println!("peak rss at start: {}", rss_label());

    // Parse: the file read and decode only, no app or cache work.
    let mut parse_samples = Vec::new();
    let mut data = None;
    for _ in 0..options.repeats.max(1) {
        let start = Instant::now();
        let parsed = read_osm_file(path)?;
        parse_samples.push(start.elapsed());
        data = Some(parsed);
    }
    let data = data.expect("at least one parse");
    let nodes = data.nodes.len();
    let ways = data.ways.len();
    let relations = data.relations.len();
    print_phase(
        "parse",
        "median",
        median(parse_samples),
        &format!("{nodes} nodes, {ways} ways, {relations} relations"),
    );

    // Dataset/app build: what `RosmApp::open` does after the parse. The
    // projected map cache is built lazily by the first render, not here.
    let mut init_samples = Vec::new();
    for _ in 0..options.repeats.max(1) {
        let data = read_osm_file(path)?;
        let start = Instant::now();
        let app = RosmApp::new(data);
        init_samples.push(start.elapsed());
        drop(app);
    }
    print_phase("app-init", "median", median(init_samples), "EventLoop-free app state");

    let mut app = RosmApp::new(data);

    // Full validator run over the unchanged document.
    if options.validate {
        let mut validate_samples = Vec::new();
        for _ in 0..options.repeats.max(1) {
            let start = Instant::now();
            app.run_validator();
            validate_samples.push(start.elapsed());
        }
        print_phase(
            "validator",
            "median",
            median(validate_samples),
            &format!(
                "{} errors, {} warnings",
                app.validator.error_count(),
                app.validator.warning_count()
            ),
        );
    } else {
        println!("phase validator      skipped  (--skip-validator)");
    }

    // Render: one fit-to-country view and one four zoom levels closer. The
    // draw path is the same headless renderer `--bench-frames` uses.
    let Some((min_lat, min_lon, max_lat, max_lon)) = data_bounds(app.data()) else {
        return Err("the document has no bounds".into());
    };
    let center_lat = (min_lat + max_lat) / 2.0;
    let center_lon = (min_lon + max_lon) / 2.0;
    let rect = Rect::from_min_size(
        Pos2::ZERO,
        Vec2::new(options.size.0 as f32, options.size.1 as f32),
    );
    app.map
        .fit_bounds(rect, min_lat, min_lon, max_lat, max_lon);
    let country_zoom = app.map.zoom_level();

    for (name, zoom) in [
        ("country", country_zoom),
        ("close", country_zoom + 4.0),
    ] {
        // `set_view` clears the pending auto-fit so the canvas keeps this view.
        app.set_view(center_lat, center_lon, zoom);
        let start = Instant::now();
        let report = bench_frames(&mut app, options.size.0, options.size.1, options.frames)?;
        let wall = start.elapsed();
        let average = report.average();
        let stats = report.stats;
        print_phase(
            &format!("render-{name}"),
            "avg frame",
            average.total(),
            &format!(
                "ui {:.1} ms, tessellate {:.1} ms, gpu {:.1} ms; z {:.2}; \
                 ways {} visible / {} drawn / {} points, nodes {} visible / {} drawn, \
                 relations {} areas / {} rings",
                millis(average.ui),
                millis(average.tessellate),
                millis(average.gpu),
                app.map.zoom_level(),
                stats.ways_visible,
                stats.ways_drawn,
                stats.way_points,
                stats.nodes_visible,
                stats.nodes_drawn,
                stats.relation_areas,
                stats.relation_rings,
            ),
        );
        println!(
            "render-{name}: {} frames in {:.1} ms (includes warm-up and setup)",
            report.frames.len(),
            millis(wall)
        );
    }

    println!(
        "total wall {:.1} ms, peak rss {}",
        millis(total_start.elapsed()),
        rss_label()
    );
    Ok(())
}
