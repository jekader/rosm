//! The photos/audio window: import, list, correlate with the GPX track.

use egui::RichText;

use crate::app::RosmApp;
use crate::media::{format_time, MediaKind};

pub fn windows(app: &mut RosmApp, ui: &mut egui::Ui) {
    if !app.media.open {
        return;
    }
    let ctx = ui.ctx().clone();
    let mut open = true;
    let mut import = false;
    let mut correlate = false;
    let mut remove = None;
    let mut select = None;
    egui::Window::new("Photos and audio")
        .collapsible(false)
        .resizable(true)
        .default_width(560.0)
        .max_height(620.0)
        .open(&mut open)
        .show(&ctx, |ui| {
            let media = &mut app.media;
            ui.horizontal(|ui| {
                ui.label("File or folder:");
                ui.add(
                    egui::TextEdit::singleline(&mut media.path_input)
                        .desired_width(340.0)
                        .hint_text("/path/to/photos or IMG_0001.jpg"),
                );
                if ui.button("Import").clicked() {
                    import = true;
                }
            });
            ui.horizontal(|ui| {
                ui.checkbox(&mut media.visible, "Show markers on the map");
                if ui.button("Correlate with GPX").clicked() {
                    correlate = true;
                }
            });
            if let Some(error) = &media.error {
                ui.label(RichText::new(error).color(egui::Color32::from_rgb(240, 120, 120)));
            }
            ui.separator();
            if media.entries.is_empty() {
                ui.label(
                    RichText::new(
                        "Import geotagged JPEG photos or WAV/MP3 audio files. Photos get \
                         their position from EXIF; every timed file is placed on a GPX \
                         track by time when you correlate.",
                    )
                    .weak(),
                );
                return;
            }
            egui::ScrollArea::vertical()
                .max_height(260.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    for (index, entry) in media.entries.iter().enumerate() {
                        ui.horizontal(|ui| {
                            let time = entry
                                .time
                                .map(format_time)
                                .unwrap_or_else(|| "no time".to_owned());
                            let label = format!(
                                "{} · {} · {time}",
                                entry.kind.label(),
                                entry.name()
                            );
                            if ui
                                .selectable_label(media.selected == Some(index), label)
                                .clicked()
                            {
                                select = Some(index);
                            }
                            if ui.small_button("×").clicked() {
                                remove = Some(index);
                            }
                        });
                    }
                });
            if let Some(index) = media.selected
                && let Some(entry) = media.entries.get(index)
            {
                ui.separator();
                let title = match entry.kind {
                    MediaKind::Photo => "Photo",
                    MediaKind::Audio => "Audio",
                };
                ui.label(RichText::new(format!("{title}: {}", entry.name())).strong());
                ui.label(format!("Path: {}", entry.path.display()));
                ui.label(format!(
                    "Time: {}",
                    entry
                        .time
                        .map(format_time)
                        .unwrap_or_else(|| "unknown".to_owned())
                ));
                let position = |value: Option<(f64, f64)>| match value {
                    Some((lat, lon)) => format!("{lat:.7}, {lon:.7}"),
                    None => "-".to_owned(),
                };
                ui.label(format!("Position: {}", position(entry.position)));
                ui.label(format!("Track position: {}", position(entry.track_position)));
                if let Some(offset) = entry.offset {
                    ui.label(format!("Offset to the nearest track point: {offset:.0} s"));
                }
                if let Some(duration) = entry.duration {
                    ui.label(format!("Duration: {duration:.1} s"));
                }
            }
            ui.separator();
            ui.label(
                RichText::new(
                    "Photos without GPS are placed on the track at their EXIF time; files \
                     without EXIF time use a timestamp in the file name or the file's \
                     modification time.",
                )
                .weak()
                .size(11.5),
            );
        });
    if import {
        app.import_media_path();
    }
    if correlate {
        app.correlate_media();
    }
    if let Some(index) = remove {
        app.media.remove(index);
    }
    if let Some(index) = select {
        app.media.selected = Some(index);
    }
    if !open {
        app.media.open = false;
    }
}
