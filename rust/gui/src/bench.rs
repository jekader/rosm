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
use rosm_core::{DataSet, Editor, Primitive};

use crate::app::{RosmApp, read_osm_file};
use crate::budget::{FRAME_VERTEX_BUDGET, Layer, MAX_BUFFER_BYTES, VERTEX_BYTES};
use crate::map::data_bounds;
use crate::screenshot::{bench_frames, bench_frames_with};
use crate::tools::Selection;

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

#[derive(Clone, Copy, Debug)]
pub struct EditOptions {
    pub repeats: usize,
}

fn median_seconds(samples: &[Duration]) -> f64 {
    let mut sorted = samples.to_vec();
    sorted.sort_unstable();
    sorted[sorted.len() / 2].as_secs_f64()
}

fn print_edit_line(name: &str, seconds: f64, note: &str) {
    println!("phase {name:<18} {:9.1} ms  {note}", seconds * 1000.0);
}

fn subset(data: &DataSet, divisor: usize) -> DataSet {
    let divisor = divisor.max(1);
    let nodes = data.nodes.len() / divisor;
    let ways = data.ways.len() / divisor;
    let relations = data.relations.len() / divisor;
    DataSet {
        nodes: data
            .nodes
            .iter()
            .take(nodes)
            .map(|(id, node)| (*id, node.clone()))
            .collect(),
        ways: data
            .ways
            .iter()
            .take(ways)
            .map(|(id, way)| (*id, way.clone()))
            .collect(),
        relations: data
            .relations
            .iter()
            .take(relations)
            .map(|(id, relation)| (*id, relation.clone()))
            .collect(),
        bounds: data.bounds,
        node_order: data.node_order.iter().take(nodes).copied().collect(),
        way_order: data.way_order.iter().take(ways).copied().collect(),
        relation_order: data
            .relation_order
            .iter()
            .take(relations)
            .copied()
            .collect(),
    }
}

/// Measures the edit snapshot cost: a whole `DataSet` clone, the three maps
/// separately, real single commands through [`Editor`] and undo, how the clone
/// scales with the number of primitives, and the delete/compaction path (time
/// per delete, lookup time and leaf memory before and after a mass deletion,
/// with the automatic compaction on and off).
pub fn run_edits(path: &Path, options: EditOptions) -> Result<(), Box<dyn Error>> {
    let data = read_osm_file(path)?;
    let repeats = options.repeats.max(1);
    let (nodes, ways, relations) = (data.nodes.len(), data.ways.len(), data.relations.len());
    println!(
        "rosm-gui edit bench: {} ({nodes} nodes, {ways} ways, {relations} relations), repeats {repeats}",
        path.display(),
    );

    let mut whole = Vec::new();
    for _ in 0..repeats {
        let start = Instant::now();
        let copy = data.clone();
        whole.push(start.elapsed());
        std::hint::black_box(&copy);
        drop(copy);
    }
    print_edit_line(
        "edit-clone",
        median_seconds(&whole),
        "whole DataSet, the one snapshot every command pays",
    );

    let mut maps = [Vec::new(), Vec::new(), Vec::new(), Vec::new()];
    for _ in 0..repeats {
        let start = Instant::now();
        let copy = data.nodes.clone();
        maps[0].push(start.elapsed());
        std::hint::black_box(&copy);
        drop(copy);

        let start = Instant::now();
        let copy = data.ways.clone();
        maps[1].push(start.elapsed());
        std::hint::black_box(&copy);
        drop(copy);

        let start = Instant::now();
        let copy = data.relations.clone();
        maps[2].push(start.elapsed());
        std::hint::black_box(&copy);
        drop(copy);

        let start = Instant::now();
        let copy = (
            data.node_order.clone(),
            data.way_order.clone(),
            data.relation_order.clone(),
        );
        maps[3].push(start.elapsed());
        std::hint::black_box(&copy);
        drop(copy);
    }
    print_edit_line("edit-clone-nodes", median_seconds(&maps[0]), &format!("{nodes} entries"));
    print_edit_line("edit-clone-ways", median_seconds(&maps[1]), &format!("{ways} entries"));
    print_edit_line(
        "edit-clone-relations",
        median_seconds(&maps[2]),
        &format!("{relations} entries"),
    );
    print_edit_line("edit-clone-orders", median_seconds(&maps[3]), "three Vec<i64>");

    let node_id = *data.nodes.keys().next().expect("at least one node");
    let node = data.node(node_id).expect("node exists");
    let (lat, lon) = (node.lat, node.lon);
    let (way_id, split_node) = data
        .ways
        .iter()
        .find(|(_, way)| way.nodes.len() >= 4)
        .map(|(id, way)| (*id, way.nodes[way.nodes.len() / 2]))
        .expect("a way with at least four nodes");

    let command = |name: &str,
                   run: &dyn Fn(&mut Editor),
                   data: &DataSet,
                   repeats: usize| {
        let mut command_samples = Vec::new();
        let mut undo_samples = Vec::new();
        for _ in 0..repeats {
            let mut editor = Editor::from_data(data.clone());
            let start = Instant::now();
            run(&mut editor);
            command_samples.push(start.elapsed());
            std::hint::black_box(&editor);
            let start = Instant::now();
            editor.undo();
            undo_samples.push(start.elapsed());
            std::hint::black_box(&editor);
        }
        println!(
            "phase edit-{:<13} {:9.1} ms  undo {:6.3} ms",
            name,
            median_seconds(&command_samples) * 1000.0,
            median_seconds(&undo_samples) * 1000.0,
        );
    };
    command(
        "move-node",
        &|editor| {
            editor
                .move_node(node_id, lat + 0.0001, lon + 0.0001)
                .expect("move succeeds");
        },
        &data,
        repeats,
    );
    command(
        "set-tag",
        &|editor| {
            editor
                .set_tag(Primitive::Node(node_id), "rosm:bench", Some("yes"))
                .expect("tag succeeds");
        },
        &data,
        repeats,
    );
    command(
        "split-way",
        &|editor| {
            editor.split_way(way_id, &[split_node]).expect("split succeeds");
        },
        &data,
        repeats,
    );
    command(
        "reverse-way",
        &|editor| {
            editor.reverse_way(way_id).expect("reverse succeeds");
        },
        &data,
        repeats,
    );

    println!("phase edit-scaling: whole DataSet clone by size");
    for divisor in [8usize, 4, 2, 1] {
        let small = subset(&data, divisor);
        let count = small.nodes.len();
        let mut samples = Vec::new();
        for _ in 0..repeats {
            let start = Instant::now();
            let copy = small.clone();
            samples.push(start.elapsed());
            std::hint::black_box(&copy);
            drop(copy);
        }
        let seconds = median_seconds(&samples);
        println!(
            "phase edit-scale-{:<4} {:9.1} ms  {:>7} nodes, {:>8.2} ns/node",
            format!("1/{divisor}"),
            seconds * 1000.0,
            count,
            seconds * 1e9 / count.max(1) as f64,
        );
    }

    // Delete-heavy bench: the leaves a mass deletion empties, and what
    // compaction gives back. Each run starts from a freshly packed map so its
    // leaves are not shared with the document.
    println!("phase delete-bench: 90% of each map removed one primitive at a time");
    let mut way_ids = Vec::new();
    let mut keep_ways = Vec::new();
    for (index, id) in data.ways.keys().copied().enumerate() {
        if index % 10 == 0 {
            keep_ways.push(id);
        } else {
            way_ids.push(id);
        }
    }
    let way_entries: Vec<_> = data.ways.iter().map(|(id, way)| (*id, way.clone())).collect();
    delete_bench("ways", &way_entries, &way_ids, &keep_ways);

    let mut node_ids = Vec::new();
    let mut keep_nodes = Vec::new();
    for (index, id) in data.nodes.keys().copied().enumerate() {
        if index % 10 == 0 {
            keep_nodes.push(id);
        } else {
            node_ids.push(id);
        }
    }
    let node_entries: Vec<_> = data.nodes.iter().map(|(id, node)| (*id, node.clone())).collect();
    delete_bench("nodes", &node_entries, &node_ids, &keep_nodes);
    Ok(())
}

/// Lookup cost over a fixed number of probes: `hits` are keys still in the
/// map, `misses` keys already removed. Returns nanoseconds per lookup.
fn probe_lookups<V: Clone>(
    map: &rosm_core::pmap::PMap<i64, V>,
    hits: &[i64],
    misses: &[i64],
    probes: usize,
) -> (f64, f64) {
    let mut sink = 0usize;
    let start = Instant::now();
    for index in 0..probes {
        if map.get(&hits[index % hits.len()]).is_some() {
            sink += 1;
        }
    }
    let hit = start.elapsed().as_secs_f64() * 1e9 / probes as f64;
    let start = Instant::now();
    for index in 0..probes {
        if map.get(&misses[index % misses.len()]).is_none() {
            sink += 1;
        }
    }
    let miss = start.elapsed().as_secs_f64() * 1e9 / probes as f64;
    std::hint::black_box(sink);
    (hit, miss)
}

/// One mass deletion on a fresh map, with compaction on and off, printing the
/// delete cost, the lookup cost and the leaf memory at each step.
fn delete_bench<V: Clone>(
    label: &str,
    entries: &[(i64, V)],
    delete: &[i64],
    keep: &[i64],
) {
    const PROBES: usize = 100_000;
    let entry_bytes = std::mem::size_of::<(i64, V)>();
    let leaf_mib = |capacity: usize| capacity as f64 * entry_bytes as f64 / (1024.0 * 1024.0);
    let build = || -> rosm_core::pmap::PMap<i64, V> { entries.iter().cloned().collect() };

    println!(
        "phase delete-{label:<10} {} of {} removed, {PROBES} lookups per probe, {} bytes/entry",
        delete.len(),
        entries.len(),
        entry_bytes,
    );

    for (mode, auto) in [("auto", true), ("off", false)] {
        let mut map = build();
        map.set_auto_compact(auto);
        let before = map.stats();
        let (hit_before, miss_before) = probe_lookups(&map, keep, delete, PROBES);
        let start = Instant::now();
        for id in delete {
            map.remove(id);
        }
        let elapsed = start.elapsed().as_secs_f64();
        let (hit_after, miss_after) = probe_lookups(&map, keep, delete, PROBES);
        let after = map.stats();
        println!(
            "phase delete-{label}-{mode:<6} {:9.1} ms  {:7.3} us/del  leaves {:>4} -> {:<4}  \
             capacity {:>7} -> {:<7}  map {:6.2} -> {:6.2} MiB",
            elapsed * 1000.0,
            elapsed * 1e6 / delete.len().max(1) as f64,
            before.leaves,
            after.leaves,
            before.capacity,
            after.capacity,
            leaf_mib(before.capacity),
            leaf_mib(after.capacity),
        );
        println!(
            "phase delete-{label}-{mode:<6} lookup hit {:6.1} -> {:<6.1} ns  miss {:6.1} -> {:.1} ns",
            hit_before, hit_after, miss_before, miss_after,
        );
        if !auto {
            let start = Instant::now();
            map.compact();
            let elapsed = start.elapsed().as_secs_f64();
            let compacted = map.stats();
            println!(
                "phase delete-{label}-compact {:9.1} ms  leaves {:>4} -> {:<4}  capacity {:>7} -> {:<7}  \
                 map {:6.2} -> {:6.2} MiB",
                elapsed * 1000.0,
                after.leaves,
                compacted.leaves,
                after.capacity,
                compacted.capacity,
                leaf_mib(after.capacity),
                leaf_mib(compacted.capacity),
            );
        }
    }
}

/// A synthetic dense dataset for the vertex bench and the budget regression
/// tests: `nodes` nodes on a square grid and `ways` ways chaining ten
/// neighbouring nodes with a mix of major, minor, area and thin-line tags.
pub fn synthetic_dataset(nodes: usize, ways: usize) -> DataSet {
    let mut data = DataSet::default();
    let side = (nodes as f64).sqrt().ceil().max(1.0) as usize;
    for index in 0..nodes {
        let (row, col) = (index / side, index % side);
        let mut node = crate::osm::Node::new(
            index as i64 + 1,
            47.0 + row as f64 * 0.02,
            9.0 + col as f64 * 0.02,
        );
        if index % 1000 == 0 {
            node.tags.put("place", "city");
            node.tags.put("name", format!("City {}", index / 1000));
        }
        data.insert_node(node);
    }
    for index in 0..ways {
        let mut way = crate::osm::Way::new(index as i64 + 1);
        let start = (index * 7) % nodes.max(1);
        for offset in 0..50 {
            way.nodes.push(((start + offset) % nodes.max(1)) as i64 + 1);
        }
        match index % 4 {
            0 => {
                way.tags.put("highway", "primary");
            }
            1 => {
                way.tags.put("highway", "residential");
            }
            2 => {
                way.tags.put("building", "yes");
            }
            _ => {
                way.tags.put("highway", "footway");
            }
        }
        data.insert_way(way);
    }
    data
}

/// What the `--bench-vertices` diagnostic paints.
#[derive(Clone, Debug)]
pub struct VertexOptions {
    pub size: (u32, u32),
    /// Slippy-map zoom levels (the status-bar z).
    pub zooms: Vec<f64>,
    /// Vertex allowance; `usize::MAX` measures the undegraded frame.
    pub budget: usize,
}

impl Default for VertexOptions {
    fn default() -> Self {
        Self {
            size: (1280, 800),
            zooms: vec![4.0, 6.0, 8.0, 10.0, 12.0, 14.0, 16.0, 19.0],
            budget: usize::MAX,
        }
    }
}

/// Reports the shapes and vertices one frame would emit per layer type at a
/// set of zoom levels, for an OSM file or a synthetic dataset. The budget is
/// unlimited here, so the numbers are the full cost the paint path would pay
/// without degradation.
pub fn run_vertices(
    path: Option<&Path>,
    synthetic: Option<(usize, usize)>,
    options: &VertexOptions,
) -> Result<(), Box<dyn Error>> {
    let (data, title) = match (path, synthetic) {
        (Some(path), _) => (
            read_osm_file(path)?,
            format!("{} ({:.2} MiB)", path.display(), mebibytes(std::fs::metadata(path)?.len())),
        ),
        (None, Some((nodes, ways))) => (
            synthetic_dataset(nodes, ways),
            format!("synthetic {nodes} nodes x {ways} ways"),
        ),
        (None, None) => {
            return Err("--bench-vertices needs an OSM file or --synthetic NxM".into());
        }
    };
    let (nodes, ways, relations) = (data.nodes.len(), data.ways.len(), data.relations.len());
    let mut app = RosmApp::new(data);
    let Some((min_lat, min_lon, max_lat, max_lon)) = data_bounds(app.data()) else {
        return Err("the document has no bounds".into());
    };
    let (center_lat, center_lon) = ((min_lat + max_lat) / 2.0, (min_lon + max_lon) / 2.0);
    let rect = Rect::from_min_size(
        Pos2::ZERO,
        Vec2::new(options.size.0 as f32, options.size.1 as f32),
    );
    let painter = egui::Painter::new(
        egui::Context::default(),
        egui::LayerId::background(),
        rect,
    );
    // Measure the undegraded frame unless a budget was given.
    app.map.set_vertex_budget(options.budget);
    println!(
        "rosm-gui vertex bench: {title} ({nodes} nodes, {ways} ways, {relations} relations), \
         {}x{}, budget {} (8 M vertices = {} MiB by default)",
        options.size.0,
        options.size.1,
        if options.budget == usize::MAX {
            "unlimited".to_owned()
        } else {
            options.budget.to_string()
        },
        FRAME_VERTEX_BUDGET * VERTEX_BYTES / (1024 * 1024),
    );
    for &zoom_level in &options.zooms {
        app.set_view(center_lat, center_lon, zoom_level);
        app.map.paint(
            &painter,
            rect,
            app.data(),
            &Selection::default(),
            None,
            None,
        );
        let stats = app.map.last_stats();
        let total = stats.vertices.total();
        let bytes = total.vertices * VERTEX_BYTES;
        println!(
            "zoom {:5.1}  detail {:<10} shapes {:>8}  vertices {:>10}  {:>8.2} MiB  {:5.1}% of 256 MiB  dropped {}  scene {}  plan {}",
            zoom_level,
            stats.detail.label(),
            total.shapes,
            total.vertices,
            mebibytes(bytes as u64),
            bytes as f64 * 100.0 / MAX_BUFFER_BYTES as f64,
            stats.dropped.shapes,
            stats.scene_vertices,
            stats.plan_vertices,
        );
        for layer in Layer::ALL {
            let cost = stats.vertices.get(layer);
            if cost.shapes > 0 {
                println!(
                    "    {:<11} shapes {:>8}  vertices {:>10}",
                    layer.label(),
                    cost.shapes,
                    cost.vertices
                );
            }
        }
    }
    Ok(())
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

/// Pans the map by 100 px steps at two zoom levels and reports the average
/// frame time, so a pan optimised for cached shapes can be compared with the
/// uncached path on the same data.
pub fn run_pan(
    path: &Path,
    size: (u32, u32),
    frames: usize,
) -> Result<(), Box<dyn Error>> {
    let data = read_osm_file(path)?;
    let mut app = RosmApp::new(data);
    let Some((min_lat, min_lon, max_lat, max_lon)) = data_bounds(app.data()) else {
        return Err("the document has no bounds".into());
    };
    let (center_lat, center_lon) = ((min_lat + max_lat) / 2.0, (min_lon + max_lon) / 2.0);
    let rect = Rect::from_min_size(
        Pos2::ZERO,
        Vec2::new(size.0 as f32, size.1 as f32),
    );
    app.map
        .fit_bounds(rect, min_lat, min_lon, max_lat, max_lon);
    let country_zoom = app.map.zoom_level();
    println!(
        "rosm-gui pan bench: {} at {}x{}, {} frames per zoom",
        path.display(),
        size.0,
        size.1,
        frames
    );
    for (name, zoom) in [("country", country_zoom), ("close", country_zoom + 4.0)] {
        app.set_view(center_lat, center_lon, zoom);
        let builds_before = app.map.shape_cache_builds();
        let hits_before = app.map.shape_cache_hits();
        // Pan 100 px per frame, reversing every two steps so the view stays
        // inside the pre-rendered margin.
        let mut travelled = 0.0f32;
        let mut direction = 1.0f32;
        let report = bench_frames_with(&mut app, size.0, size.1, frames, |app| {
            app.map.pan(Vec2::new(100.0 * direction, 0.0));
            travelled += 100.0;
            if travelled >= 200.0 {
                travelled = 0.0;
                direction = -direction;
            }
        })?;
        let average = report.average();
        let stats = report.stats;
        println!(
            "pan-{name}: z {:.2}, {} frames, avg {:.1} ms ({:.1} fps): ui {:.1} ms, \
             tessellate {:.1} ms, gpu {:.1} ms; cache builds {}, hits {}; ways {} drawn / \
             {} points, nodes {} drawn, detail {}, adaptive {}",
            app.map.zoom_level(),
            report.frames.len(),
            millis(average.total()),
            1.0 / average.total().as_secs_f64().max(1e-9),
            millis(average.ui),
            millis(average.tessellate),
            millis(average.gpu),
            app.map.shape_cache_builds() - builds_before,
            app.map.shape_cache_hits() - hits_before,
            stats.ways_drawn,
            stats.way_points,
            stats.nodes_drawn,
            stats.detail.label(),
            stats.adaptive.label(),
        );
    }
    println!("peak rss {}", rss_label());
    Ok(())
}
