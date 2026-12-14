//! Drag-and-drop files: open dropped OSM data, GPX tracks and imagery XML.
//!
//! The drop hint is an overlay drawn while files hover over the window. It
//! names the files and the formats ROSM understands, so a drop never has to be
//! a guess. The file-open path is the same one the File menu and the file
//! selector use.

use std::path::{Path, PathBuf};

use egui::{Align2, Frame, Id, Margin, Order, RichText, Stroke};

use super::theme;
use crate::app::RosmApp;

/// What a dropped file should become.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DroppedKind {
    Osm,
    Gpx,
    Imagery,
}

/// Classifies a path by its content: the compression from the magic bytes and
/// the payload (OSM XML, GPX, PBF) from the decompressed head. An XML head
/// that is neither is OSM XML unless it names an imagery service
/// (`<maps>` / `<map ...>`), which is how JOSM ships imagery.
pub fn kind_for_path(path: &Path) -> Option<DroppedKind> {
    let head = rosm_core::formats::read_head(path, 8192).ok()?;
    match rosm_core::formats::payload(&head) {
        Some(rosm_core::formats::Payload::OsmXml | rosm_core::formats::Payload::Pbf) => {
            Some(DroppedKind::Osm)
        }
        Some(rosm_core::formats::Payload::Gpx) => Some(DroppedKind::Gpx),
        None => {
            let text = String::from_utf8_lossy(&head);
            let looks_xml = text.trim_start_matches('\u{feff}').trim_start().starts_with('<');
            looks_xml.then(|| classify_xml(&text))
        }
    }
}

/// The `.xml` decision, split out so it is testable without a file.
pub fn classify_xml(text: &str) -> DroppedKind {
    let head: String = text.chars().take(8192).collect();
    if head.contains("<osm") {
        DroppedKind::Osm
    } else if head.contains("<maps") || head.contains("<map ") {
        DroppedKind::Imagery
    } else {
        DroppedKind::Osm
    }
}

/// Handles every file dropped on the window this frame.
pub fn handle_dropped(app: &mut RosmApp, ctx: &egui::Context) {
    let paths: Vec<PathBuf> = ctx.input(|input| {
        input
            .raw
            .dropped_files
            .iter()
            .map(|file| file.path().to_path_buf())
            .collect()
    });
    for path in paths {
        if let Err(error) = open_dropped_file(app, &path) {
            app.shell.set_status(error);
        }
    }
}

/// Opens one dropped file through its normal layer path.
pub fn open_dropped_file(app: &mut RosmApp, path: &Path) -> Result<(), String> {
    match kind_for_path(path) {
        Some(DroppedKind::Osm) => app
            .open_data_layer(path)
            .map(|_| ())
            .map_err(|error| format!("Could not open {}: {error}", path.display())),
        Some(DroppedKind::Gpx) => {
            let index = app
                .layers
                .import_gpx(path)
                .map_err(|error| format!("Could not import {}: {error}", path.display()))?;
            crate::layer_dock::place_new_layer(app, crate::layer_dock::LayerRef::Extra(index));
            app.shell.set_status(app.shell.tf("Imported {0} as a GPX layer", &[&path.display()]));
            Ok(())
        }
        Some(DroppedKind::Imagery) => import_imagery_file(app, path),
        None => Err(app.shell.tf(
            "{0} is not an OSM XML/PBF, GPX or imagery XML file",
            &[&path.display()],
        )),
    }
}

fn import_imagery_file(app: &mut RosmApp, path: &Path) -> Result<(), String> {
    let text = std::fs::read_to_string(path)
        .map_err(|error| format!("Could not read {}: {error}", path.display()))?;
    let (presets, mut warnings) = crate::imagery::parse_imagery_xml(&text);
    if presets.is_empty() {
        let detail = warnings
            .first()
            .cloned()
            .unwrap_or_else(|| "no usable <map> entry".to_owned());
        return Err(format!("{}: {detail}", path.display()));
    }
    let mut count = 0;
    for preset in presets {
        match app.layers.add_imagery_named(&preset.name, &preset.url) {
            Ok(index) => {
                crate::layer_dock::place_new_layer(
                    app,
                    crate::layer_dock::LayerRef::Extra(index),
                );
                count += 1;
            }
            Err(error) => warnings.push(format!("{}: {error}", preset.name)),
        }
    }
    app.shell.set_status(app.shell.tf("Added {0} imagery layer(s) from {1}", &[&count, &path.display()]));
    Ok(())
}

/// The file names shown in the drop hint: a scripted demo first, otherwise the
/// files the desktop reports as hovering over the window.
pub fn hint_files(app: &RosmApp, ctx: &egui::Context) -> Vec<String> {
    if !app.shell.drop_hint_demo.is_empty() {
        return app.shell.drop_hint_demo.clone();
    }
    ctx.input(|input| {
        input
            .raw
            .hovered_files
            .iter()
            .map(|file| {
                file.path
                    .as_ref()
                    .and_then(|path| path.file_name())
                    .and_then(|name| name.to_str())
                    .map(str::to_owned)
                    .or_else(|| (!file.mime.is_empty()).then(|| file.mime.clone()))
                    .unwrap_or_else(|| "file".to_owned())
            })
            .collect()
    })
}

/// Draws the "drop to open" overlay while files hover over the window.
pub fn show_hint(app: &mut RosmApp, ui: &mut egui::Ui) {
    let files = hint_files(app, ui.ctx());
    if files.is_empty() {
        return;
    }
    let tr = app.shell.language;
    let ctx = ui.ctx().clone();
    egui::Area::new(Id::unique("drop_hint"))
        .order(Order::Foreground)
        .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
        .fade_in(false)
        .show(&ctx, |ui| {
            Frame::new()
                .fill(theme::section_bg(ui.visuals().dark_mode))
                .stroke(Stroke::new(1.5, theme::ACCENT))
                .corner_radius(egui::CornerRadius::same(12))
                .inner_margin(Margin::same(18))
                .show(ui, |ui| {
                    ui.set_max_width(440.0);
                    ui.vertical_centered(|ui| {
                        ui.label(RichText::new(tr.t("Drop files to open")).strong().size(18.0));
                        ui.add_space(6.0);
                        for name in files.iter().take(6) {
                            ui.label(RichText::new(name).monospace());
                        }
                        if files.len() > 6 {
                            ui.label(
                                RichText::new(format!("+{} more", files.len() - 6)).weak(),
                            );
                        }
                        ui.add_space(8.0);
                        ui.label(
                            RichText::new(tr.t(
                                "OSM XML/PBF opens a data layer · GPX and imagery XML add overlay layers",
                            ))
                            .weak()
                            .size(11.5),
                        );
                    });
                });
        });
}

/// Whether a layer is a GPX layer; used by the drop tests.
#[cfg(test)]
fn last_is_gpx(app: &RosmApp) -> bool {
    matches!(app.layers.items.last(), Some(crate::layers::Layer::Gpx(_)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layers::Layer;

    fn fixture(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("fixtures")
            .join(name)
    }

    fn app() -> RosmApp {
        RosmApp::open(&fixture("crossingWays.osm")).expect("fixture parses")
    }

    #[test]
    fn content_chooses_the_layer_kind() {
        assert_eq!(
            kind_for_path(&fixture("crossingWays.osm")),
            Some(DroppedKind::Osm)
        );
        assert_eq!(kind_for_path(&fixture("track.gpx")), Some(DroppedKind::Gpx));
        // The extension does not decide: a GPX named .osm and an OSM file
        // named .gpx still land on their content.
        let dir = std::env::temp_dir().join("rosm-drop-sniff");
        std::fs::create_dir_all(&dir).unwrap();
        let gpx_as_osm = dir.join("track.osm");
        std::fs::copy(fixture("track.gpx"), &gpx_as_osm).unwrap();
        assert_eq!(kind_for_path(&gpx_as_osm), Some(DroppedKind::Gpx));
        let osm_as_gpx = dir.join("map.gpx");
        std::fs::copy(fixture("crossingWays.osm"), &osm_as_gpx).unwrap();
        assert_eq!(kind_for_path(&osm_as_gpx), Some(DroppedKind::Osm));
        // A gzipped OSM file is detected through its magic bytes.
        let gz = dir.join("map.osm.gz");
        let compressed =
            rosm_core::inflate::gzip_compress(&std::fs::read(fixture("crossingWays.osm")).unwrap());
        std::fs::write(&gz, compressed).unwrap();
        assert_eq!(kind_for_path(&gz), Some(DroppedKind::Osm));
        let text = dir.join("notes.txt");
        std::fs::write(&text, "just notes").unwrap();
        assert_eq!(kind_for_path(&text), None);
        assert_eq!(kind_for_path(Path::new("photo.png")), None);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn xml_is_osm_or_imagery_by_its_root() {
        assert_eq!(
            classify_xml("<?xml?><osm version='0.6'></osm>"),
            DroppedKind::Osm
        );
        assert_eq!(
            classify_xml("<?xml?><maps><map id='a' url='x'/></maps>"),
            DroppedKind::Imagery
        );
        assert_eq!(
            kind_for_path(&fixture("crossingWays.osm")),
            Some(DroppedKind::Osm)
        );
    }

    #[test]
    fn dropping_osm_opens_it_as_another_data_layer() {
        let mut app = app();
        let before = app.data_layers.len();
        open_dropped_file(&mut app, &fixture("crossingWays.osm")).expect("drop opens");
        assert_eq!(app.data_layers.len(), before + 1);
        assert!(app.active_layer_name().contains("crossingWays"));
    }

    #[test]
    fn dropping_gpx_adds_a_gpx_layer() {
        let mut app = app();
        open_dropped_file(&mut app, &fixture("track.gpx")).expect("gpx drops");
        assert!(last_is_gpx(&app));
        assert!(app.shell.status.contains("GPX"));
    }

    #[test]
    fn dropping_imagery_xml_adds_imagery_layers() {
        let mut app = app();
        open_dropped_file(&mut app, &fixture("imagery.xml")).expect("imagery drops");
        assert!(matches!(app.layers.items.last(), Some(Layer::Imagery(_))));
        assert!(app.shell.status.contains("imagery"));
    }

    #[test]
    fn unsupported_files_report_a_clear_error() {
        let mut app = app();
        let error = open_dropped_file(&mut app, Path::new("notes.txt")).unwrap_err();
        assert!(error.contains("notes.txt"));
        assert!(error.contains("not an OSM"));
    }

    #[test]
    fn the_demo_hint_wins_over_real_hover_files() {
        let mut app = app();
        app.shell.drop_hint_demo = vec!["map.osm".to_owned(), "track.gpx".to_owned()];
        let ctx = egui::Context::default();
        assert_eq!(
            hint_files(&app, &ctx),
            vec!["map.osm".to_owned(), "track.gpx".to_owned()]
        );
    }
}
