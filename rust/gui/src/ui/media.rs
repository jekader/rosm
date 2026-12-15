//! The photos/audio window: import, list, correlate with the GPX track, show
//! thumbnails, open the photo viewer and play the audio layer.

use std::time::Instant;

use egui::RichText;

use crate::app::RosmApp;
use crate::audio::format_clock;
use crate::media::{format_time, Media, MediaKind};

/// Advances the audio clock and loads the photo thumbnails before the canvas
/// paints them.
pub fn prepare(app: &mut RosmApp, ctx: &egui::Context) {
    app.media.tick_audio(Instant::now());
    if app.media.playback.is_playing() {
        // The position is wall-clock based, so keep frames coming while the
        // play head has to move.
        ctx.request_repaint();
    }
    app.media.ensure_thumbnails(ctx);
}

pub fn windows(app: &mut RosmApp, ui: &mut egui::Ui) {
    let ctx = ui.ctx().clone();
    if app.media.open {
        media_window(app, &ctx);
    }
    if app.media.viewer.is_some() {
        viewer_window(app, &ctx);
    }
    if app.media.audio_window {
        audio_window(app, &ctx);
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
    let mut open_audio = None;
    crate::ui::windows::window(
        app,
        ctx,
        "photos_and_audio",
        tr.t("Photos and audio"),
        egui::vec2(560.0, 560.0),
    )
    .open(&mut open)
    .show(ctx, |ui| {
            let media = &mut app.media;
            crate::ui::rtl::horizontal_wrapped(ui, |ui| {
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
            crate::ui::rtl::horizontal(ui, |ui| {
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
                        "Import geotagged JPEG photos or WAV/FLAC/OGG audio files. Photos get \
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
                        crate::ui::rtl::horizontal(ui, |ui| {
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
                                match entry.kind {
                                    MediaKind::Photo => open_viewer = Some(index),
                                    MediaKind::Audio => open_audio = Some(index),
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
            if let Some(index) = media.selected {
                let details = media.entries.get(index).map(|entry| {
                    (
                        entry.kind,
                        entry.name(),
                        entry.path.display().to_string(),
                        entry
                            .time
                            .map(format_time)
                            .unwrap_or_else(|| tr.t("unknown").to_owned()),
                        entry.position,
                        entry.track_position,
                        entry.offset,
                        entry.duration,
                    )
                });
                if let Some((kind, name, path, time, position, track, offset, duration)) = details {
                    ui.separator();
                    let title = match kind {
                        MediaKind::Photo => tr.t("Photo"),
                        MediaKind::Audio => tr.t("Audio"),
                    };
                    ui.label(RichText::new(format!("{title}: {name}")).strong());
                    ui.label(format!("{}: {path}", tr.t("Path")));
                    ui.label(format!("{}: {time}", tr.t("Time")));
                    let show = |value: Option<(f64, f64)>| match value {
                        Some((lat, lon)) => format!("{lat:.7}, {lon:.7}"),
                        None => "-".to_owned(),
                    };
                    ui.label(format!("{}: {}", tr.t("Position"), show(position)));
                    ui.label(format!("{}: {}", tr.t("Track position"), show(track)));
                    if let Some(offset) = offset {
                        ui.label(format!("{}: {offset:.0} s", tr.t("Offset to the nearest track point")));
                    }
                    if let Some(duration) = duration {
                        ui.label(format!("{}: {duration:.1} s", tr.t("Duration")));
                    }
                    match kind {
                        MediaKind::Photo => {
                            if ui.button(tr.t("Open photo")).clicked() {
                                open_viewer = Some(index);
                            }
                        }
                        MediaKind::Audio => {
                            ui.add_space(2.0);
                            audio_controls(ui, media, index);
                        }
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
    if let Some(index) = open_audio {
        app.media.select_audio(index);
    }
    if !open {
        app.media.open = false;
    }
}

/// Draws a clickable progress bar; returns the seek target in seconds when
/// the bar was clicked and the duration is known.
fn progress_bar(ui: &mut egui::Ui, position: f64, duration: Option<f64>) -> Option<f64> {
    let width = ui.available_width().max(120.0);
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(width, 18.0), egui::Sense::click());
    let visuals = ui.visuals();
    let painter = ui.painter();
    painter.rect_filled(rect, 3.0, visuals.extreme_bg_color);
    if let Some(duration) = duration
        && duration > 0.0
    {
        let fraction = (position / duration).clamp(0.0, 1.0) as f32;
        let filled = egui::Rect::from_min_size(
            rect.min,
            egui::vec2(rect.width() * fraction, rect.height()),
        );
        painter.rect_filled(filled, 3.0, visuals.selection.bg_fill);
    }
    let text = format!(
        "{} / {}",
        format_clock(position),
        duration.map(format_clock).unwrap_or_else(|| "--:--".to_owned())
    );
    painter.text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        text,
        egui::FontId::proportional(11.0),
        visuals.text_color(),
    );
    let duration = duration?;
    if response.clicked() {
        response
            .interact_pointer_pos()
            .map(|pos| (((pos.x - rect.left()) / rect.width()).clamp(0.0, 1.0) as f64) * duration)
    } else {
        None
    }
}

/// Play/pause/stop, jump, seek and sync-offset controls for one audio entry.
fn audio_controls(ui: &mut egui::Ui, media: &mut Media, index: usize) {
    let now = Instant::now();
    let position = if media.playing == Some(index) {
        media.position_at(now)
    } else {
        0.0
    };
    let duration = media.entries.get(index).and_then(|entry| entry.duration);
    let playing = media.playing == Some(index) && media.playback.is_playing();
    crate::ui::rtl::horizontal_wrapped(ui, |ui| {
        if ui
            .button(if playing { "Pause" } else { "Play" })
            .clicked()
        {
            if playing {
                media.pause_audio(now);
            } else if let Err(error) = media.play_audio(index, now) {
                media.status = Some(error);
            }
        }
        if ui.button("Stop").clicked() {
            media.stop_audio();
        }
        if ui
            .button("Prev")
            .on_hover_text("Previous audio waypoint")
            .clicked()
        {
            media.next_audio(false);
        }
        if ui
            .button("Next")
            .on_hover_text("Next audio waypoint")
            .clicked()
        {
            media.next_audio(true);
        }
    });
    if let Some(target) = progress_bar(ui, position, duration) {
        media.seek_audio(target, now);
    }
    crate::ui::rtl::horizontal(ui, |ui| {
        ui.label("Sync offset:");
        let mut offset = media
            .entries
            .get(index)
            .map(|entry| entry.sync_offset)
            .unwrap_or(0.0);
        if ui
            .add(
                egui::DragValue::new(&mut offset)
                    .speed(0.1)
                    .range(-3600.0..=3600.0)
                    .suffix(" s"),
            )
            .changed()
        {
            media.set_sync_offset(index, offset);
        }
        if ui.button("Reset").clicked() {
            media.set_sync_offset(index, 0.0);
        }
        if let Some(player) = media.playback.player() {
            ui.label(RichText::new(player.kind.label()).weak().size(10.5));
        }
    });
    if let Some(status) = &media.status {
        ui.label(RichText::new(status).weak().size(11.0));
    }
}

/// The audio window's caption line: the recording time and the marker
/// position. The file path gets its own truncated row so a long path cannot
/// push the controls down.
fn audio_caption(
    time: Option<i64>,
    marker: Option<(f64, f64)>,
    tr: crate::i18n::Language,
) -> String {
    let time = time
        .map(format_time)
        .unwrap_or_else(|| tr.t("unknown").to_owned());
    let position = marker
        .map(|(lat, lon)| format!("{lat:.7}, {lon:.7}"))
        .unwrap_or_else(|| "-".to_owned());
    format!("{time} · {position}")
}

/// The small audio player window for the selected (or playing) recording.
fn audio_window(app: &mut RosmApp, ctx: &egui::Context) {
    let tr = app.shell.language;
    let index = app
        .media
        .selected
        .filter(|index| {
            app.media
                .entries
                .get(*index)
                .is_some_and(|entry| entry.kind == MediaKind::Audio)
        })
        .or(app.media.playing)
        .or_else(|| app.media.audio_indices().first().copied());
    let Some(index) = index else {
        app.media.audio_window = false;
        return;
    };
    let mut open = true;
    let Some(entry) = app.media.entries.get(index) else {
        app.media.audio_window = false;
        return;
    };
    let title = entry.name();
    let path = entry.path.display().to_string();
    let caption = audio_caption(entry.time, entry.marker(), tr);
    crate::ui::windows::window(
        app,
        ctx,
        "audio_player",
        tr.t("Audio"),
        egui::vec2(380.0, 190.0),
    )
    .open(&mut open)
    .show(ctx, |ui| {
        ui.label(RichText::new(title.clone()).strong());
        ui.label(RichText::new(caption).weak().size(11.0));
        ui.add(egui::Label::new(RichText::new(path.clone()).weak().size(11.0)).truncate())
            .on_hover_text(path);
        ui.separator();
        audio_controls(ui, &mut app.media, index);
        ui.separator();
        if ui
            .selectable_label(
                app.shell.tool == crate::ui::Tool::PlayHead,
                tr.t("Set position on map"),
            )
            .on_hover_text(tr.t(
                "Click or drag on the GPX track to move the play head; Esc restores",
            ))
            .clicked()
        {
            app.activate_tool(crate::ui::Tool::PlayHead);
        }
    });
    if !open {
        app.media.audio_window = false;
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
    crate::ui::windows::window(
        app,
        ctx,
        "photo_viewer",
        tr.t("Photo"),
        egui::vec2(640.0, 600.0),
    )
    .open(&mut open)
    .show(ctx, |ui| {
            ui.label(RichText::new(title.clone()).strong());
            ui.label(
                RichText::new(format!("{time} · {position} · {}", path.display()))
                    .weak()
                    .size(11.5),
            );
            crate::ui::rtl::horizontal(ui, |ui| {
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

#[cfg(test)]
mod tests {
    use super::audio_caption;
    use crate::i18n::Language;

    #[test]
    fn the_audio_caption_keeps_the_path_out_of_the_first_line() {
        let caption = audio_caption(Some(0), Some((52.9, 8.4)), Language::english());
        assert!(caption.contains("1970-01-01T00:00:00Z"), "{caption}");
        assert!(caption.contains("52.9000000, 8.4000000"), "{caption}");
        assert!(!caption.contains('/'), "{caption}");
        assert_eq!(
            audio_caption(None, None, Language::english()),
            "unknown · -"
        );
    }
}
