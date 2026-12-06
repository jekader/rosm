//! `rosm-gui` — an egui/wgpu map viewer for OpenStreetMap data.
//!
//! Usage:
//!   rosm-gui <file.osm>
//!   rosm-gui --screenshot <out.png> [--size WxH] <file.osm>

mod app;
mod map;
mod osm;
mod screenshot;

use std::io;
use std::path::PathBuf;

const USAGE: &str = "\
rosm-gui - a ROSM OpenStreetMap viewer

USAGE:
    rosm-gui <file.osm>
    rosm-gui --screenshot <out.png> [--size WxH] <file.osm>

OPTIONS:
    --screenshot <out.png>  Render one frame headlessly and save it as a PNG.
    --size <WxH>            Screenshot size in pixels (default 900x600).
    -h, --help              Print this help.";

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut file: Option<PathBuf> = None;
    let mut screenshot: Option<PathBuf> = None;
    let mut size = (900u32, 600u32);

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
            "-h" | "--help" => {
                println!("{USAGE}");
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

    let file = file.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("missing OSM file\n\n{USAGE}"),
        )
    })?;
    let mut app = app::RosmApp::open(&file)?;

    if let Some(out) = screenshot {
        screenshot::render_frame(&mut app, size.0, size.1, &out)?;
        println!("wrote {}", out.display());
        return Ok(());
    }

    let options = eframe::NativeOptions {
        renderer: eframe::Renderer::Wgpu,
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1000.0, 700.0])
            .with_title(format!("rosm-gui – {}", file.display())),
        ..Default::default()
    };
    eframe::run_native(
        "rosm-gui",
        options,
        Box::new(move |_cc| Ok(Box::new(app) as Box<dyn eframe::App>)),
    )?;
    Ok(())
}
