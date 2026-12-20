//! `rosm-gui` — an egui/wgpu OpenStreetMap editor shell.
//!
//! Usage:
//!   rosm-gui <file.osm>
//!   rosm-gui --screenshot <out.png> [--size WxH] [--select KIND:ID] [--script FILE] <file.osm>
//!   rosm-gui --bench-frames N [--size WxH] <file.osm>
//!   rosm-gui --bench-perf [--frames N] [--repeat N] [--size WxH] <file.osm>

mod adaptive;
mod app;
mod area;
mod audio;
mod autosave;
mod build_info;
mod bench;
mod bidi;
mod budget;
mod bundled_plugins;
mod cursor;
mod data_layers;
mod file_picker;
mod filter;
mod grid;
mod help;
mod history;
mod i18n;
mod imagery;
mod imagery_catalogue;
mod gpx;
mod gpx_export;
mod layer_dock;
mod layers;
mod links;
mod map;
mod mapcss;
mod mappaint;
mod mcp_renderer;
mod media;
mod merge;
mod osm;
mod preset_text;
mod portal;
mod relations;
mod remote_control;
mod restart;
mod route;
mod screenshot;
mod services;
mod session;
mod settings;
mod script;
mod search;
mod spatial;
mod startup;
mod svg;
mod tag_checker;
mod tag_index;
mod tags;
mod territories;
mod tile_cache;
mod tile_info;
mod tools;
mod ui;
mod validator;
mod waymesh;

use std::io;
use std::path::PathBuf;

use osm::PrimitiveRef;

const USAGE: &str = "\
ROSM - a pure-Rust OpenStreetMap editor

USAGE:
    rosm-gui [<file.osm>]
    rosm-gui --screenshot <out.png> [--size WxH] [--style NAME|FILE] [--select KIND:ID] [--script FILE] [--script-times] <file.osm>
    rosm-gui --bench-frames N [--size WxH] [--style NAME|FILE] <file.osm>
    rosm-gui --bench-perf [--frames N] [--repeat N] [--size WxH] <file.osm>
    rosm-gui --bench-pan [--frames N] [--size WxH] <file.osm>
    rosm-gui --bench-edit [--repeat N] <file.osm>
    rosm-gui --bench-vertices [--zooms Z,Z,...] [--size WxH] [--synthetic NxM] [<file.osm>]
    rosm-gui --validate-dump <out.tsv> <file.osm>
    rosm-gui --mcp [--allow-write-dir DIR] [<file.osm>]
    rosm-gui --agent-http <port> --token <token> [--allow-write-dir DIR] [<file.osm>]

OPTIONS:
    --screenshot <out.png>  Render one frame headlessly and save it as a PNG.
    --bench-frames <N>      Render N frames headlessly and print the average phase times.
    --bench-perf            Time parse, app build, validator and two map views.
    --bench-pan             Pan the map by 100 px steps at two zoom levels and time the frames.
    --bench-edit            Time the edit snapshot clone, real commands, undo and mass deletion.
    --bench-vertices        Report shapes and vertices per layer at each zoom level.
    --zooms <Z,Z,...>       Zoom levels for --bench-vertices (default 4,6,8,10,12,14,16,19).
    --vertex-budget <N>     Vertex allowance for --bench-vertices (default unlimited).
    --synthetic <NxM>       Generate N nodes and M ways instead of reading a file.
    --validate-dump <out>   Run the validator once and write every finding as TSV.
    --mcp                   Serve the MCP agent API on stdin/stdout (headless).
    --agent-http <port>     Serve the loopback HTTP agent API on this port (headless).
    --file-dialog-probe     Report which file chooser this environment would use.
    --token <token>         The bearer token the HTTP agent API requires.
    --allow-write-dir <D>   Let an agent save under this directory.
    --frames <N>            Frames per view for --bench-perf (default 10).
    --repeat <N>            Repeats for the parse/build/validator phases (default 3).
    --skip-validator        Leave the validator phase out of --bench-perf.
    --size <WxH>            Screenshot/bench size in pixels (default 1280x800).
    --pixels-per-point <f>  Headless screenshot scale (default 1.0; 1.5 or 2.0
                            simulate a HiDPI window of the same pixel size).
    --style <NAME|FILE>     Map paint style: a built-in name (JOSM default, Minimal)
                            or a .mapcss file path.
    --select <KIND:ID>      Preselect a primitive, e.g. way:-103749.
    --map-cursor <MODE>    Map pointer: custom (JOSM sprite, default) or system.
    --cursor-debug         Print one map-cursor diagnostic line per second.
    --quiet                Suppress the startup debug banner (ROSM_QUIET_BANNER=1).
    --script <FILE>         Run a scripted edit state before the window/screenshot.
    --script-times          Print one timing per script command (profiling).
    --check-layout          After a screenshot, report text clipped sideways or
                            drawn with a glyph the font lacks, and fail on any.
    -h, --help              Print this help.
    -V, --version           Print the version.";

/// eframe's event-loop hook for the documented Unix backend override.
///
/// Winit itself removed `WINIT_UNIX_BACKEND` in 0.29, so ROSM translates the
/// same `x11`/`wayland` spelling to the builder's forced-backend call. An
/// unknown value is ignored, exactly like the old winit variable.
#[cfg(target_os = "linux")]
fn unix_backend_hook() -> Option<eframe::EventLoopBuilderHook> {
    let value = std::env::var("WINIT_UNIX_BACKEND").ok()?;
    match value.trim().to_ascii_lowercase().as_str() {
        "x11" => Some(Box::new(|builder| {
            use winit::platform::x11::EventLoopBuilderExtX11 as _;
            builder.with_x11();
        })),
        "wayland" => Some(Box::new(|builder| {
            use winit::platform::wayland::EventLoopBuilderExtWayland as _;
            builder.with_wayland();
        })),
        _ => None,
    }
}

/// Runs one headless agent transport: MCP on stdio or the loopback HTTP API.
fn run_agent(
    file: Option<&std::path::Path>,
    mcp: bool,
    http_port: Option<u16>,
    token: Option<String>,
    allow_write_dir: Option<PathBuf>,
) -> Result<(), Box<dyn std::error::Error>> {
    let session = match file {
        Some(file) => rosm_core::agent::AgentSession::open_path(file)?,
        None => rosm_core::agent::AgentSession::from_data(osm::DataSet::default()),
    };
    let mut session = session.with_renderer(Box::new(mcp_renderer::GuiAgentRenderer::new()));
    if let Some(dir) = allow_write_dir {
        session = session.with_write_dir(dir);
    }
    if mcp {
        let stdin = io::stdin();
        let stdout = io::stdout();
        rosm_core::agent::mcp::serve(stdin.lock(), stdout.lock(), &mut session)?;
        return Ok(());
    }
    let port = http_port.expect("the caller checked --agent-http");
    let token = token.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "--agent-http needs --token <token>",
        )
    })?;
    let handle = rosm_core::agent::http::AgentHandle::new(session);
    let server = rosm_core::agent::http::AgentHttpServer::start(handle, port, token)
        .map_err(io::Error::other)?;
    eprintln!(
        "agent HTTP API listening on http://127.0.0.1:{}/api/v1/",
        server.bound_port()
    );
    loop {
        std::thread::park();
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut file: Option<PathBuf> = None;
    let mut screenshot: Option<PathBuf> = None;
    let mut bench: Option<usize> = None;
    let mut script: Option<PathBuf> = None;
    let mut script_times = false;
    let mut check_layout = false;
    let mut style: Option<String> = None;
    let mut size = (1280u32, 800u32);
    let mut pixels_per_point: Option<f32> = None;
    let mut selection: Option<PrimitiveRef> = None;
    let mut map_cursor: Option<cursor::MapCursorMode> = None;
    let mut cursor_debug = false;
    let mut quiet = false;
    let mut bench_perf = false;
    let mut bench_edit = false;
    let mut bench_pan = false;
    let mut bench_vertices = false;
    let mut vertex_zooms: Option<Vec<f64>> = None;
    let mut vertex_budget: Option<usize> = None;
    let mut synthetic: Option<(usize, usize)> = None;
    let mut perf_frames = 10usize;
    let mut perf_repeats = 3usize;
    let mut perf_validate = true;
    let mut validate_dump: Option<PathBuf> = None;
    let mut mcp = false;
    let mut agent_http: Option<u16> = None;
    let mut file_dialog_probe = false;
    let mut token: Option<String> = None;
    let mut allow_write_dir: Option<PathBuf> = None;

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--screenshot" => {
                screenshot = Some(PathBuf::from(args.next().ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "--screenshot needs an output path",
                    )
                })?));
            }
            "--bench-frames" => {
                let value = args.next().ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidInput, "--bench-frames needs a count")
                })?;
                bench = Some(value.parse().map_err(|_| {
                    io::Error::new(io::ErrorKind::InvalidInput, "bad frame count")
                })?);
            }
            "--bench-perf" => bench_perf = true,
            "--bench-edit" => bench_edit = true,
            "--bench-pan" => bench_pan = true,
            "--bench-vertices" => bench_vertices = true,
            "--zooms" => {
                let value = args.next().ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidInput, "--zooms needs a comma-separated list")
                })?;
                let zooms: Vec<f64> = value
                    .split(',')
                    .filter(|part| !part.trim().is_empty())
                    .map(|part| part.trim().parse::<f64>())
                    .collect::<Result<_, _>>()
                    .map_err(|_| {
                        io::Error::new(io::ErrorKind::InvalidInput, "bad zoom level in --zooms")
                    })?;
                if zooms.is_empty() {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "--zooms needs at least one level",
                    )
                    .into());
                }
                vertex_zooms = Some(zooms);
            }
            "--vertex-budget" => {
                let value = args.next().ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidInput, "--vertex-budget needs a count")
                })?;
                vertex_budget = Some(value.parse().map_err(|_| {
                    io::Error::new(io::ErrorKind::InvalidInput, "bad vertex budget")
                })?);
            }
            "--synthetic" => {
                let value = args.next().ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidInput, "--synthetic needs NxM")
                })?;
                let (nodes, ways) = value
                    .split_once(['x', ','])
                    .ok_or_else(|| {
                        io::Error::new(io::ErrorKind::InvalidInput, "--synthetic needs NxM")
                    })?;
                synthetic = Some((
                    nodes.trim().parse().map_err(|_| {
                        io::Error::new(io::ErrorKind::InvalidInput, "bad node count")
                    })?,
                    ways.trim().parse().map_err(|_| {
                        io::Error::new(io::ErrorKind::InvalidInput, "bad way count")
                    })?,
                ));
            }
            "--skip-validator" => perf_validate = false,
            "--validate-dump" => {
                validate_dump = Some(PathBuf::from(args.next().ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "--validate-dump needs an output path",
                    )
                })?));
            }
            "--frames" => {
                let value = args.next().ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidInput, "--frames needs a count")
                })?;
                perf_frames = value.parse().map_err(|_| {
                    io::Error::new(io::ErrorKind::InvalidInput, "bad frame count")
                })?;
            }
            "--repeat" => {
                let value = args.next().ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidInput, "--repeat needs a count")
                })?;
                perf_repeats = value.parse().map_err(|_| {
                    io::Error::new(io::ErrorKind::InvalidInput, "bad repeat count")
                })?;
            }
            "--size" => {
                let value = args.next().ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidInput, "--size needs WxH")
                })?;
                let (w, h) = value.split_once('x').ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "--size expects WxH, e.g. 900x600",
                    )
                })?;
                size = (
                    w.parse().map_err(|_| {
                        io::Error::new(io::ErrorKind::InvalidInput, "bad screenshot width")
                    })?,
                    h.parse().map_err(|_| {
                        io::Error::new(io::ErrorKind::InvalidInput, "bad screenshot height")
                    })?,
                );
            }
            "--pixels-per-point" => {
                let value = args.next().ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "--pixels-per-point needs a number",
                    )
                })?;
                let parsed: f32 = value.parse().map_err(|_| {
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        format!("--pixels-per-point expects a number, got {value:?}"),
                    )
                })?;
                if !parsed.is_finite() || parsed <= 0.0 {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        format!("--pixels-per-point must be positive, got {value:?}"),
                    )
                    .into());
                }
                pixels_per_point = Some(parsed);
            }
            "--check-layout" => check_layout = true,
            "--file-dialog-probe" => file_dialog_probe = true,
            "--mcp" => mcp = true,
            "--agent-http" => {
                let value = args.next().ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidInput, "--agent-http needs a port")
                })?;
                agent_http = Some(value.parse().map_err(|_| {
                    io::Error::new(io::ErrorKind::InvalidInput, "bad agent HTTP port")
                })?);
            }
            "--token" => {
                token = Some(args.next().ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidInput, "--token needs a value")
                })?);
            }
            "--allow-write-dir" => {
                allow_write_dir = Some(PathBuf::from(args.next().ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "--allow-write-dir needs a directory",
                    )
                })?));
            }
            "--select" => {
                let value = args.next().ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidInput, "--select needs KIND:ID")
                })?;
                selection = Some(PrimitiveRef::parse(&value).ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        format!("--select expects node:ID, way:ID or relation:ID, got {value}"),
                    )
                })?);
            }
            "--map-cursor" => {
                let value = args.next().ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "--map-cursor needs custom or system",
                    )
                })?;
                map_cursor = Some(cursor::MapCursorMode::from_key(&value).ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        format!("--map-cursor expects custom or system, got {value:?}"),
                    )
                })?);
            }
            "--cursor-debug" => cursor_debug = true,
            "--quiet" => quiet = true,
            "--script" => {
                script = Some(PathBuf::from(args.next().ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidInput, "--script needs a file")
                })?));
            }
            "--script-times" => script_times = true,
            "--style" => {
                style = Some(args.next().ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidInput, "--style needs a name or file")
                })?);
            }
            "-h" | "--help" => {
                println!("{USAGE}");
                return Ok(());
            }
            "-V" | "--version" => {
                println!("rosm-gui {}", crate::build_info::VERSION);
                return Ok(());
            }
            other if other.starts_with('-') => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("unknown option {other}\n\n{USAGE}"),
                )
                .into());
            }
            path => {
                if file.replace(PathBuf::from(path)).is_some() {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "only one OSM file can be opened at a time",
                    )
                    .into());
                }
            }
        }
    }

    let file = file;
    if file_dialog_probe {
        file_picker::print_probe();
        return Ok(());
    }
    if mcp || agent_http.is_some() {
        return run_agent(file.as_deref(), mcp, agent_http, token, allow_write_dir);
    }
    if bench_perf {
        let Some(file) = file.as_ref() else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("--bench-perf needs an OSM file\n\n{USAGE}"),
            )
            .into());
        };
        bench::run(
            file,
            bench::PerfOptions {
                repeats: perf_repeats,
                frames: perf_frames,
                size,
                validate: perf_validate,
            },
        )?;
        return Ok(());
    }
    if bench_pan {
        let Some(file) = file.as_ref() else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("--bench-pan needs an OSM file\n\n{USAGE}"),
            )
            .into());
        };
        bench::run_pan(file, size, perf_frames)?;
        return Ok(());
    }
    if bench_edit {
        let Some(file) = file.as_ref() else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("--bench-edit needs an OSM file\n\n{USAGE}"),
            )
            .into());
        };
        bench::run_edits(
            file,
            bench::EditOptions {
                repeats: perf_repeats,
            },
        )?;
        return Ok(());
    }
    if bench_vertices {
        let mut options = bench::VertexOptions::default();
        options.size = size;
        if let Some(zooms) = vertex_zooms {
            options.zooms = zooms;
        }
        if let Some(budget) = vertex_budget {
            options.budget = budget;
        }
        bench::run_vertices(file.as_deref(), synthetic, &options)?;
        return Ok(());
    }
    if let Some(out) = validate_dump {
        let Some(file) = file.as_ref() else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("--validate-dump needs an OSM file\n\n{USAGE}"),
            )
            .into());
        };
        bench::validate_dump(file, &out)?;
        return Ok(());
    }
    let parse_start = std::time::Instant::now();
    let mut app = match file.as_ref() {
        Some(file) => app::RosmApp::open_any(file)?,
        // A session restore (or simply an empty editor) is the JOSM-like
        // start when no file is named on the command line.
        None => app::RosmApp::new(osm::DataSet::default()),
    };
    app.started_with_file = file.is_some();
    // Scan the preset directory at startup; Preferences -> Presets can reload
    // it later without a restart.
    app.load_installed_presets();
    // Scripted and headless runs exist to produce docs or benchmarks. Their
    // demo state (for example the rotated engineering grid) must not be
    // written back as the user's own preference.
    if script.is_some() || screenshot.is_some() || bench.is_some() {
        app.persist_ui_settings = false;
    }
    if let Err(error) = app.load_default_settings() {
        eprintln!("warning: could not load the OAuth settings: {error}");
    }
    // The saved preference is loaded with the settings; the environment and
    // the command line override it for this run.
    app.map_cursor.env_override = cursor::MapCursorMode::from_env();
    app.map_cursor.cli_override = map_cursor;
    app.map_cursor.xwayland = cursor::runs_under_xwayland();
    app.map_cursor.backend = cursor::unix_backend();
    app.cursor_debug.enabled =
        cursor_debug || std::env::var("ROSM_CURSOR_DEBUG").as_deref() == Ok("1");
    // One startup block: the build, the cursor/style sources and the artwork
    // self-test. Screenshot runs print it too, and it stays in the app log.
    let map_cursor_settings = app.map_cursor;
    let cursor_debug_enabled = app.cursor_debug.enabled;
    if startup::enabled(quiet, |name| std::env::var(name).ok()) {
        startup::announce(&mut app, map_cursor_settings, cursor_debug_enabled);
    }
    // Load the plugins after the settings: the config holds the SHA-256
    // allow-list that decides whether a module outside the user plugin
    // directory may run.
    app.load_wasm_plugins();
    app.restore_plugin_choices();
    let parse_time = parse_start.elapsed();
    if let Some(primitive) = selection {
        if !app.select_primitive(primitive) {
            let named = file
                .as_ref()
                .map(|file| file.display().to_string())
                .unwrap_or_else(|| "the empty document".to_owned());
            eprintln!(
                "warning: {} is not in {}",
                primitive.label(),
                named
            );
        }
    }
    if let Some(style) = style {
        let path = PathBuf::from(&style);
        let result = if path.is_file() {
            app.map.style.load_file(&path)
        } else {
            let id = if style.contains(':') {
                style.clone()
            } else {
                format!("builtin:{style}")
            };
            app.map.style.select(&id)
        };
        result.map_err(|error| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("could not use map style {style}: {error}"),
            )
        })?;
    }
    let scripted = script.is_some();
    if let Some(script_path) = script {
        let text = std::fs::read_to_string(&script_path)?;
        if script_times {
            let mut commands = 0usize;
            let mut total = std::time::Duration::ZERO;
            script::run_script_profiled(&mut app, &text, |timing| {
                commands += 1;
                total += timing.elapsed;
                println!(
                    "script line {:>3}: {:>9.1} ms  {}",
                    timing.line,
                    timing.elapsed.as_secs_f64() * 1000.0,
                    timing.command
                );
            })
            .map_err(|error| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("{}: {error}", script_path.display()),
                )
            })?;
            println!(
                "script total: {:.1} ms in {commands} command(s)",
                total.as_secs_f64() * 1000.0
            );
        } else {
            script::run_script(&mut app, &text).map_err(|error| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("{}: {error}", script_path.display()),
                )
            })?;
        }
    }

    if scripted && screenshot.is_none() && bench.is_none() {
        // A scripted run is not an interactive session: it has done its work
        // and must exit without opening a window or touching user state.
        return Ok(());
    }

    if let Some(out) = screenshot {
        let problems = screenshot::render_frame_report_at(
            &mut app,
            size.0,
            size.1,
            pixels_per_point.unwrap_or(1.0),
            &out,
        )?;
        println!("wrote {}", out.display());
        if check_layout && !problems.is_empty() {
            for problem in &problems {
                eprintln!("layout: {problem}");
            }
            return Err(format!("{} layout problem(s) in {}", problems.len(), out.display()).into());
        }
        return Ok(());
    }

    if let Some(frames) = bench {
        let report = screenshot::bench_frames(&mut app, size.0, size.1, frames)?;
        let average = report.average();
        let stats = report.stats;
        println!(
            "parse {:.1} ms",
            parse_time.as_secs_f64() * 1000.0
        );
        println!(
            "bench {} frames at {}x{}: avg {:.1} ms (ui {:.1}, tessellate {:.1}, gpu {:.1})",
            report.frames.len(),
            size.0,
            size.1,
            average.total().as_secs_f64() * 1000.0,
            average.ui.as_secs_f64() * 1000.0,
            average.tessellate.as_secs_f64() * 1000.0,
            average.gpu.as_secs_f64() * 1000.0,
        );
        println!(
            "paint: ways {} total / {} visible / {} drawn ({} points); nodes {} total / {} visible / {} drawn; node LOD {}; detail {} adaptive {}; {} egui shapes",
            stats.ways,
            stats.ways_visible,
            stats.ways_drawn,
            stats.way_points,
            stats.nodes,
            stats.nodes_visible,
            stats.nodes_drawn,
            stats.node_lod,
            stats.detail.label(),
            stats.adaptive.label(),
            report.shapes,
        );
        let policy = app.shell.performance.policy();
        println!(
            "adaptive: {} (drop above {:.1} ms for {} frames, restore below {:.1} ms for {} frames), level {}",
            if policy.enabled { "Auto" } else { "Off" },
            policy.drop_ms,
            policy.drop_frames,
            policy.recover_ms,
            policy.recover_frames,
            app.perf.level().label(),
        );
        return Ok(());
    }

    // Interactive start: offer crash leftovers and, when no file was named,
    // the stored session. Headless runs returned above, so they never read or
    // write the user's real autosave/session directories.
    // This is the only place a system file chooser becomes available: a real
    // user click in the visible window. Scripted, headless and agent runs
    // returned above and keep the in-app selector.
    app.allow_system_file_dialog = true;
    app.startup_check();

    let mut options = eframe::NativeOptions {
        renderer: eframe::Renderer::Wgpu,
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([900.0, 600.0])
            .with_title("ROSM"),
        ..Default::default()
    };
    #[cfg(target_os = "linux")]
    {
        options.event_loop_builder = unix_backend_hook();
    }
    eframe::run_native(
        "ROSM",
        options,
        Box::new(move |_cc| Ok(Box::new(app) as Box<dyn eframe::App>)),
    )?;
    Ok(())
}
