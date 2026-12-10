//! The photos/audio window: import, list, correlate with the GPX track, show
//! thumbnails and open the photo viewer.

use egui::RichText;

use crate::app::RosmApp;
use crate::media::{format_time, MediaKind};

/// Loads the photo thumbnails before the canvas paints them.
pub fn prepare(app: &mut RosmApp, ctx: &egui::Context) {
    let tr = app.shell.language;
    app.media.ensure_thumbnails(ctx);
}

pub fn windows(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    let ctx = ui.ctx().clone();
    if app.media.open {
        media_window(app, &ctx);
    }
    if app.media.viewer.is_some() {
        viewer_window(app, &ctx);
    }
}

fn media_window(app: &mut RosmApp, ctx: &egui::Context) {
    let tr = app.shell.language;
    let mut open = true;
    let mut import = false;
    let mut browse = false;
    let mut correlate = false;
    let mut remove = None;
    let mut select = None;
    let mut open_viewer = None;
    egui::Window::new(tr.t("Photos and audio"))
        .collapsible(false)
        .resizable(true)
        .default_rect(egui::Rect::from_min_size(
            egui::pos2(20.0, 60.0),
            egui::vec2(560.0, 560.0),
        ))
        .max_height(640.0)
        .open(&mut open)
        .fade_in(false)
        .show(ctx, |ui| {
            let media = &mut app.media;
            ui.horizontal(|ui| {
                ui.label(tr.t("File or folder:"));
                ui.add(
                    egui::TextEdit::singleline(&mut media.path_input)
                        .desired_width(340.0)
                        .hint_text(tr.t("/path/to/photos or IMG_0001.jpg")),
                );
                if ui.button(tr.t("Import")).clicked() {
                    import = true;
                }
                if ui.button(tr.t("Browse…")).clicked() {
                    browse = true;
                }
            });
            ui.horizontal(|ui| {
                ui.checkbox(&mut media.visible, tr.t("Show markers on the map"));
                if ui.button(tr.t("Correlate with GPX")).clicked() {
                    correlate = true;
                }
            });
            if let Some(error) = &media.error {
                ui.label(RichText::new(error).color(egui::Color32::from_rgb(240, 120, 120)));
            }
            ui.separator();
            if media.entries.is_empty() {
                ui.label(
                    RichText::new(tr.t(
                        "Import geotagged JPEG photos or WAV/MP3 audio files. Photos get \
                         their position from EXIF; every timed file is placed on a GPX \
                         track by time when you correlate.",
                    ))
                    .weak(),
                );
                return;
            }
            egui::ScrollArea::vertical()
                .id_salt("media_entry_list")
                .max_height(280.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    for index in 0..media.entries.len() {
                        let entry = &media.entries[index];
                        ui.horizontal(|ui| {
                            if let Some(texture) = media.thumbnail(index) {
                                let size = texture.resolution_vec2();
                                let scale = (44.0 / size.x).min(32.0 / size.y).min(1.0);
                                ui.add(
                                    egui::Image::new(egui::load::SizedTexture::new(
                                        texture.id(),
                                        size * scale,
                                    ))
                                    .corner_radius(2.0),
                                );
                            } else {
                                ui.add_space(44.0);
                            }
                            let time = entry
                                .time
                                .map(format_time)
                                .unwrap_or_else(|| tr.t("no time").to_owned());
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
                                if entry.kind == MediaKind::Photo {
                                    open_viewer = Some(index);
                                }
                            }
                            if entry.kind == MediaKind::Photo && ui.small_button(tr.t("Show")).clicked()
                            {
                                open_viewer = Some(index);
                            }
                            if ui.small_button(tr.t("×")).clicked() {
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
                    MediaKind::Photo => tr.t("Photo"),
                    MediaKind::Audio => tr.t("Audio"),
                };
                ui.label(RichText::new(format!("{title}: {}", entry.name())).strong());
                ui.label(format!("{}: {}", tr.t("Path"), entry.path.display()));
                ui.label(format!(
                    "{}: {}",
                    tr.t("Time"),
                    entry
                        .time
                        .map(format_time)
                        .unwrap_or_else(|| tr.t("unknown").to_owned())
                ));
                let position = |value: Option<(f64, f64)>| match value {
                    Some((lat, lon)) => format!("{lat:.7}, {lon:.7}"),
                    None => "-".to_owned(),
                };
                ui.label(format!("{}: {}", tr.t("Position"), position(entry.position)));
                ui.label(format!("{}: {}", tr.t("Track position"), position(entry.track_position)));
                if let Some(offset) = entry.offset {
                    ui.label(format!("{}: {offset:.0} s", tr.t("Offset to the nearest track point")));
                }
                if let Some(duration) = entry.duration {
                    ui.label(format!("{}: {duration:.1} s", tr.t("Duration")));
                }
                match entry.kind {
                    MediaKind::Photo => {
                        if ui.button(tr.t("Open photo")).clicked() {
                            open_viewer = Some(index);
                        }
                    }
                    MediaKind::Audio => {
                        ui.add_space(2.0);
                        ui.label(
                            RichText::new(tr.t(
                                "Audio playback is deferred: this build has no audio \
                                 backend, so the marker only shows the position, time and \
                                 duration. Open the file in your system player instead.",
                            ))
                            .weak()
                            .size(11.5),
                        );
                    }
                }
            }
            ui.separator();
            ui.label(
                RichText::new(tr.t(
                    "Photos without GPS are placed on the track at their EXIF time; files \
                     without EXIF time use a timestamp in the file name or the file's \
                     modification time.",
                ))
                .weak()
                .size(11.5),
            );
        });
    if import {
        app.import_media_path();
    }
    if browse {
        app.pick_media_file();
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
    if let Some(index) = open_viewer {
        app.media.open_viewer(index);
    }
    if !open {
        app.media.open = false;
    }
}

fn viewer_window(app: &mut RosmApp, ctx: &egui::Context) {
    let tr = app.shell.language;
    let Some(index) = app.media.viewer else {
        return;
    };
    let mut open = true;
    let mut navigate = None;
    let Some(entry) = app.media.entries.get(index) else {
        app.media.viewer = None;
        return;
    };
    let title = entry.name();
    let time = entry
        .time
        .map(format_time)
        .unwrap_or_else(|| "unknown".to_owned());
    let position = entry
        .position
        .map(|(lat, lon)| format!("{lat:.7}, {lon:.7}"))
        .unwrap_or_else(|| "-".to_owned());
    let path = entry.path.clone();
    let count = app.media.entries.len();
    let texture = app.media.viewer_image(ctx, index);
    let mut close = false;
    egui::Window::new(tr.t("Photo"))
        .collapsible(false)
        .resizable(true)
        .default_rect(egui::Rect::from_min_size(
            egui::pos2(600.0, 70.0),
            egui::vec2(640.0, 600.0),
        ))
        .open(&mut open)
        .fade_in(false)
        .show(ctx, |ui| {
            ui.label(RichText::new(title.clone()).strong());
            ui.label(
                RichText::new(format!("{time} · {position} · {}", path.display()))
                    .weak()
                    .size(11.5),
            );
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(index > 0, egui::Button::new(tr.t("Previous")))
                    .clicked()
                {
                    navigate = Some(index - 1);
                }
                if ui
                    .add_enabled(index + 1 < count, egui::Button::new(tr.t("Next")))
                    .clicked()
                {
                    navigate = Some(index + 1);
                }
                if ui.button(tr.t("Close")).clicked() {
                    close = true;
                }
            });
            ui.separator();
            if let Some(texture) = texture {
                let size = texture.resolution_vec2();
                let max = egui::vec2(
                    (ui.available_width() - 8.0).max(160.0),
                    440.0,
                );
                let scale = (max.x / size.x).min(max.y / size.y).min(1.0);
                ui.vertical_centered(|ui| {
                    ui.add(
                        egui::Image::new(egui::load::SizedTexture::new(
                            texture.id(),
                            size * scale,
                        ))
                        .corner_radius(3.0),
                    );
                });
            } else {
                ui.label(
                    RichText::new(tr.t("The photo could not be decoded."))
                        .color(egui::Color32::from_rgb(240, 120, 120)),
                );
            }
        });
    if let Some(next) = navigate {
        app.media.viewer = Some(next);
        app.media.selected = Some(next);
        app.media.viewer_texture = None;
    }
    if !open || close {
        app.media.viewer = None;
        app.media.viewer_texture = None;
    }
}
