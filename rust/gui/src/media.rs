//! Geotagged photos and the audio layer, correlated to a GPX track.
//!
//! JOSM's geoimage layer (`gui/layer/geoimage`) reads GPS position and time
//! from photo EXIF data, places markers on the map and correlates them with a
//! GPX track by time (`data/gpx/GpxImageCorrelation`); its marker layer plays
//! audio recordings (`gui/layer/markerlayer/AudioMarker`). This port has a
//! JPEG EXIF reader (GPS latitude/longitude and date/time), WAV and FLAC header
//! readers, the JOSM `YYYY-MM-DD_HH-MM-SS` file-name convention, linear
//! interpolation along the track, photo thumbnails, and an audio layer that
//! plays WAV/FLAC/OGG through `paplay`/`aplay` (see [`crate::audio`]).
//!
//! The audio layer is the collection of [`MediaEntry`] audio items in this
//! window: each recording carries its own sync offset (like JOSM's
//! `AudioMarker.syncOffset`), and both the files and their offsets are saved
//! in the session.

use std::path::{Path, PathBuf};
use std::time::{Instant, UNIX_EPOCH};

use rosm_core::gpx::Gpx;

use crate::audio::{self, AudioFormat, Playback, PlaybackState, PlayerBin, Spawner, clamp_position};
use crate::map::MapView;

/// Longest side of a map/window thumbnail, in pixels.
pub const THUMBNAIL_MAX: u32 = 96;
/// Longest side of the photo viewer image, in pixels.
pub const VIEWER_MAX: u32 = 1400;

/// Whether an entry is a photo or an audio recording.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaKind {
    Photo,
    Audio,
}

impl MediaKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Photo => "photo",
            Self::Audio => "audio",
        }
    }
}

/// One imported photo or audio file.
#[derive(Clone, Debug)]
pub struct MediaEntry {
    pub path: PathBuf,
    pub kind: MediaKind,
    /// Seconds since the Unix epoch, from EXIF, a WAV comment, the file name
    /// or the modification time.
    pub time: Option<i64>,
    /// Where the marker is drawn: the EXIF position, or the correlated GPX
    /// position when the file has none.
    pub position: Option<(f64, f64)>,
    /// The interpolated GPX position at `time`, after correlation.
    pub track_position: Option<(f64, f64)>,
    /// Seconds between `time` and the nearest track point (0 inside a segment).
    pub offset: Option<f64>,
    /// Audio length in seconds.
    pub duration: Option<f64>,
    /// Seconds the recording is shifted against the track clock (JOSM's
    /// `AudioMarker.syncOffset`). Positive means the audio is ahead.
    pub sync_offset: f64,
}

impl MediaEntry {
    pub fn name(&self) -> String {
        self.path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.path.display().to_string())
    }

    /// The position used for the map marker.
    pub fn marker(&self) -> Option<(f64, f64)> {
        self.position.or(self.track_position)
    }
}

/// The cached thumbnail state of one media entry.
#[derive(Clone, Default)]
pub enum Thumbnail {
    /// Not loaded yet (or not a photo).
    #[default]
    Missing,
    Ready(egui::TextureHandle),
    /// Decoding failed; do not retry every frame.
    Failed,
}

/// The photo/audio window and its imported entries.
#[derive(Default)]
pub struct Media {
    pub open: bool,
    pub path_input: String,
    pub entries: Vec<MediaEntry>,
    pub visible: bool,
    pub selected: Option<usize>,
    pub error: Option<String>,
    /// Parallel to `entries`: the decoded photo thumbnail for the map and list.
    pub thumbnails: Vec<Thumbnail>,
    /// The entry shown in the photo viewer window.
    pub viewer: Option<usize>,
    /// The decoded viewer image and the entry index it belongs to.
    pub viewer_texture: Option<(usize, egui::TextureHandle)>,
    /// The audio player of the layer (one recording at a time).
    pub playback: Playback,
    /// The entry index the playback belongs to.
    pub playing: Option<usize>,
    /// Whether the small audio window is open.
    pub audio_window: bool,
    /// The last player/decoder message, shown in the window.
    pub status: Option<String>,
    /// Preferred player binary (`paplay`/`aplay`); `None` follows the
    /// installed order (paplay first).
    pub preferred_player: Option<String>,
    /// Sync offset new recordings start with, in seconds.
    pub default_sync_offset: f64,
}

impl Media {
    /// Loads any missing photo thumbnails; called once per frame before paint.
    pub fn ensure_thumbnails(&mut self, ctx: &egui::Context) {
        if self.thumbnails.len() != self.entries.len() {
            self.thumbnails.resize(self.entries.len(), Thumbnail::Missing);
            self.thumbnails.truncate(self.entries.len());
        }
        if self.viewer.is_some_and(|index| index >= self.entries.len()) {
            self.viewer = None;
            self.viewer_texture = None;
        }
        for index in 0..self.entries.len() {
            if self.entries[index].kind != MediaKind::Photo {
                continue;
            }
            if !matches!(
                self.thumbnails[index],
                Thumbnail::Missing
            ) {
                continue;
            }
            self.thumbnails[index] = match thumbnail_color_image(&self.entries[index].path) {
                Ok(image) => Thumbnail::Ready(ctx.load_texture(
                    format!("rosm-media-thumbnail-{index}"),
                    image,
                    egui::TextureOptions::LINEAR,
                )),
                Err(_) => Thumbnail::Failed,
            };
        }
    }

    /// The thumbnail texture of one entry, when it decoded.
    pub fn thumbnail(&self, index: usize) -> Option<&egui::TextureHandle> {
        match self.thumbnails.get(index) {
            Some(Thumbnail::Ready(texture)) => Some(texture),
            _ => None,
        }
    }

    /// Opens the photo viewer for `index` (audio falls back to the detail pane).
    pub fn open_viewer(&mut self, index: usize) -> bool {
        if index >= self.entries.len() {
            return false;
        }
        self.selected = Some(index);
        if self.entries[index].kind == MediaKind::Photo {
            self.viewer = Some(index);
            true
        } else {
            false
        }
    }

    /// The viewer image, decoding it on first use.
    pub fn viewer_image(&mut self, ctx: &egui::Context, index: usize) -> Option<egui::TextureHandle> {
        if index >= self.entries.len() {
            return None;
        }
        if self
            .viewer_texture
            .as_ref()
            .is_some_and(|(cached, _)| *cached == index)
        {
            return self
                .viewer_texture
                .as_ref()
                .map(|(_, texture)| texture.clone());
        }
        let image = viewer_color_image(&self.entries[index].path).ok()?;
        let texture = ctx.load_texture(
            format!("rosm-media-viewer-{index}"),
            image,
            egui::TextureOptions::LINEAR,
        );
        self.viewer_texture = Some((index, texture.clone()));
        Some(texture)
    }

    /// Imports one file, or every supported file in a directory (sorted).
    pub fn import_path(&mut self, path: &Path) -> Result<usize, String> {
        self.error = None;
        let mut files = Vec::new();
        if path.is_dir() {
            let mut entries: Vec<PathBuf> = std::fs::read_dir(path)
                .map_err(|error| format!("Could not read {}: {error}", path.display()))?
                .filter_map(|entry| entry.ok().map(|entry| entry.path()))
                .filter(|path| path.is_file() && is_media_file(path))
                .collect();
            entries.sort();
            files.extend(entries);
        } else if path.is_file() {
            files.push(path.to_path_buf());
        } else {
            return Err(format!("{} does not exist", path.display()));
        }
        let mut imported = 0;
        let mut failures: Vec<String> = Vec::new();
        for file in files {
            match entry_from_file(&file) {
                Ok(mut entry) => {
                    entry.sync_offset = self.default_sync_offset;
                    self.entries.push(entry);
                    imported += 1;
                }
                Err(error) => failures.push(error),
            }
        }
        if imported > 0 {
            self.visible = true;
        }
        if !failures.is_empty() {
            self.error = Some(failures.join("; "));
        }
        if imported == 0 && self.error.is_none() {
            self.error = Some("No photo or audio files found".to_owned());
        }
        Ok(imported)
    }

    /// Correlates every timed entry with a GPX track; returns how many matched.
    pub fn correlate(&mut self, gpx: &Gpx) -> usize {
        let points = timed_points(gpx);
        if points.is_empty() {
            self.error = Some("The GPX track has no timestamps".to_owned());
            return 0;
        }
        let mut matched = 0;
        for entry in &mut self.entries {
            let Some(time) = entry.time else {
                continue;
            };
            if let Some((position, offset)) = interpolate(&points, time) {
                entry.track_position = Some(position);
                entry.offset = Some(offset);
                // Audio files have no position of their own: a centre
                // fallback from an earlier placement yields to the track.
                if entry.position.is_none() || entry.kind == MediaKind::Audio {
                    entry.position = Some(position);
                }
                matched += 1;
            }
        }
        self.error = None;
        matched
    }

    pub fn remove(&mut self, index: usize) {
        if index < self.entries.len() {
            if self.playing == Some(index) {
                self.playback.close();
                self.playing = None;
            } else if let Some(playing) = self.playing
                && playing > index
            {
                self.playing = Some(playing - 1);
            }
            self.entries.remove(index);
            if index < self.thumbnails.len() {
                self.thumbnails.remove(index);
            }
            match self.selected {
                Some(selected) if selected == index => self.selected = None,
                Some(selected) if selected > index => self.selected = Some(selected - 1),
                _ => {}
            }
            match self.viewer {
                Some(viewer) if viewer == index => {
                    self.viewer = None;
                    self.viewer_texture = None;
                }
                Some(viewer) if viewer > index => {
                    self.viewer = Some(viewer - 1);
                    self.viewer_texture = None;
                }
                _ => {}
            }
        }
    }

    /// The nearest marker within 10 pixels of `pos`, if the layer is visible.
    pub fn hit_test(
        &self,
        map: &MapView,
        rect: egui::Rect,
        pos: egui::Pos2,
    ) -> Option<usize> {
        if !self.visible {
            return None;
        }
        self.entries
            .iter()
            .enumerate()
            .filter_map(|(index, entry)| {
                let (lat, lon) = entry.marker()?;
                Some((index, map.screen_pos(rect, lat, lon)))
            })
            .filter(|(_, marker)| marker.distance(pos) <= 10.0)
            .min_by(|a, b| a.1.distance(pos).total_cmp(&b.1.distance(pos)))
            .map(|(index, _)| index)
    }

    /// The entry indices of the audio layer, in import order.
    pub fn audio_indices(&self) -> Vec<usize> {
        self.entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| entry.kind == MediaKind::Audio)
            .map(|(index, _)| index)
            .collect()
    }

    /// Selects an audio entry and opens the audio window; a different
    /// recording stops the current one.
    pub fn select_audio(&mut self, index: usize) -> bool {
        match self.entries.get(index) {
            Some(entry) if entry.kind == MediaKind::Audio => {}
            _ => return false,
        }
        self.selected = Some(index);
        self.audio_window = true;
        if self.playing.is_some_and(|playing| playing != index) {
            self.stop_audio();
        }
        true
    }

    /// Jumps to the next/previous audio waypoint (wrapping around). Returns
    /// the newly selected index.
    pub fn next_audio(&mut self, forward: bool) -> Option<usize> {
        let indices = self.audio_indices();
        if indices.is_empty() {
            return None;
        }
        let current = self
            .selected
            .filter(|selected| indices.contains(selected))
            .or(self.playing)
            .and_then(|current| indices.iter().position(|index| *index == current));
        let next = match (current, forward) {
            (Some(position), true) => (position + 1) % indices.len(),
            (Some(position), false) => (position + indices.len() - 1) % indices.len(),
            (None, true) => 0,
            (None, false) => indices.len() - 1,
        };
        let index = indices[next];
        self.select_audio(index);
        Some(index)
    }

    /// The audio format of one entry, by extension.
    pub fn audio_format(&self, index: usize) -> Option<AudioFormat> {
        let entry = self.entries.get(index)?;
        (entry.kind == MediaKind::Audio)
            .then(|| AudioFormat::from_path(&entry.path))
            .flatten()
    }

    /// Plays one audio entry with the players installed on this machine.
    pub fn play_audio(&mut self, index: usize, now: Instant) -> Result<(), String> {
        let players = audio::available_players();
        self.play_audio_with(index, &players, &audio::CommandSpawner::default(), now)
    }

    /// Plays one audio entry with injected players and spawner, for tests.
    pub fn play_audio_with(
        &mut self,
        index: usize,
        players: &[PlayerBin],
        spawner: &dyn Spawner,
        now: Instant,
    ) -> Result<(), String> {
        let Some(entry) = self.entries.get(index) else {
            let error = "No such audio entry".to_owned();
            self.status = Some(error.clone());
            return Err(error);
        };
        if entry.kind != MediaKind::Audio {
            let error = format!("{} is not an audio file", entry.name());
            self.status = Some(error.clone());
            return Err(error);
        }
        let Some(format) = AudioFormat::from_path(&entry.path) else {
            let error = format!(
                "Cannot play {}: no decoder for this audio format \
                 (the system players handle WAV, FLAC and OGG)",
                entry.name()
            );
            self.status = Some(error.clone());
            return Err(error);
        };
        self.selected = Some(index);
        self.audio_window = true;
        if self.playing.is_some_and(|playing| playing != index) {
            self.playback.close();
            self.playing = None;
        }
        self.playback.set_duration(entry.duration);
        let path = entry.path.clone();
        let name = entry.name();
        // The preferred player wins, but a player that cannot decode the
        // format still falls through to the next installed one.
        let mut ordered = players.to_vec();
        if let Some(preferred) = &self.preferred_player {
            ordered.sort_by_key(|player| u8::from(player.kind.binary() != preferred));
        }
        let player = match audio::choose_player(&ordered, format) {
            Ok(player) => player,
            Err(error) => {
                self.status = Some(error.clone());
                return Err(error);
            }
        };
        match self.playback.play(spawner, player, &path, now) {
            Ok(()) => {
                self.playing = Some(index);
                self.status = Some(format!("Playing {name}"));
                Ok(())
            }
            Err(error) => {
                self.status = Some(error.clone());
                Err(error)
            }
        }
    }

    /// Pauses the current recording (position frozen, player killed).
    pub fn pause_audio(&mut self, now: Instant) {
        self.playback.pause(now);
        if let Some(index) = self.playing
            && let Some(entry) = self.entries.get(index)
        {
            self.status = Some(format!("Paused {}", entry.name()));
        }
    }

    /// Stops the current recording and rewinds it.
    pub fn stop_audio(&mut self) {
        self.playback.stop();
        if let Some(index) = self.playing
            && let Some(entry) = self.entries.get(index)
        {
            self.status = Some(format!("Stopped {}", entry.name()));
        }
    }

    /// Seeks the tracked position (clamped to the duration).
    pub fn seek_audio(&mut self, target: f64, now: Instant) {
        self.playback.seek(target, now);
    }

    /// Advances the playback clock; call once per frame.
    pub fn tick_audio(&mut self, now: Instant) {
        let was_playing = self.playback.is_playing();
        self.playback.tick(now);
        if was_playing
            && self.playback.state() != PlaybackState::Playing
            && let Some(index) = self.playing
            && let Some(entry) = self.entries.get(index)
        {
            self.status = Some(format!("Finished {}", entry.name()));
        }
    }

    /// The tracked playback position at `now`.
    pub fn position_at(&self, now: Instant) -> f64 {
        self.playback.position_at(now)
    }

    /// Positions the play head of an entry without starting sound, as after a
    /// pause or a progress-bar click. `playing` then names the entry the
    /// playback clock belongs to (not necessarily producing sound).
    pub fn preview_audio_position(&mut self, index: usize, seconds: f64, now: Instant) {
        let Some(entry) = self.entries.get(index) else {
            return;
        };
        if entry.kind != MediaKind::Audio {
            return;
        }
        let duration = entry.duration;
        self.selected = Some(index);
        self.playing = Some(index);
        self.playback.set_duration(duration);
        self.playback.seek(seconds, now);
    }

    /// The map position of the play head: the GPX point at the recording
    /// start plus the tracked position plus the sync offset, interpolated
    /// along the track. Only entries placed by a GPX track have one.
    pub fn playhead_position(&self, gpx: Option<&Gpx>, now: Instant) -> Option<(f64, f64)> {
        let index = self.playing.or(self.selected)?;
        let entry = self.entries.get(index)?;
        if entry.kind != MediaKind::Audio || entry.track_position.is_none() {
            return None;
        }
        let time = entry.time?;
        let points = timed_points(gpx?);
        if points.is_empty() {
            return None;
        }
        let position = if self.playing == Some(index) {
            self.playback.position_at(now)
        } else {
            0.0
        };
        let track_time = time as f64 + position + entry.sync_offset;
        interpolate_at(&points, track_time).map(|(position, _)| position)
    }

    /// The audio entry the play head belongs to: the playing one, else the
    /// selected one, when it is an audio entry.
    pub fn playhead_entry(&self) -> Option<usize> {
        let index = self.playing.or(self.selected)?;
        (self.entries.get(index)?.kind == MediaKind::Audio).then_some(index)
    }

    /// Moves the play head to the nearest point of `gpx` under a map position
    /// and returns the new position in seconds. Without an audio entry or a
    /// timed track nothing moves: the play head stays at the entry position.
    pub fn seek_to_map_position(
        &mut self,
        gpx: Option<&Gpx>,
        lat: f64,
        lon: f64,
        now: Instant,
    ) -> Option<f64> {
        let index = self.playhead_entry()?;
        let entry = self.entries.get(index)?;
        let time = entry.time?;
        let points = timed_points(gpx?);
        let track_time = nearest_track_time(&points, lat, lon)?;
        let seconds = playhead_offset(time, entry.sync_offset, track_time, entry.duration);
        self.playback.set_duration(entry.duration);
        self.playback.seek(seconds, now);
        self.playing = Some(index);
        Some(seconds)
    }

    /// Places every audio entry: on the track when one is given, otherwise at
    /// the map centre.
    pub fn place_entries(&mut self, gpx: Option<&Gpx>, center: (f64, f64)) -> usize {
        if let Some(gpx) = gpx
            && !timed_points(gpx).is_empty()
        {
            return self.correlate(gpx);
        }
        let mut placed = 0;
        for entry in &mut self.entries {
            if entry.marker().is_none() {
                entry.position = Some(center);
                placed += 1;
            }
        }
        placed
    }

    /// Changes the sync offset of one entry.
    pub fn set_sync_offset(&mut self, index: usize, offset: f64) {
        if let Some(entry) = self.entries.get_mut(index) {
            entry.sync_offset = if offset.is_finite() { offset } else { 0.0 };
        }
    }
}

/// The PlayHeadDragMode gesture: a press captures the position so Esc can put
/// it back. The play position is ephemeral, so this never touches the edit
/// history.
#[derive(Clone, Copy, Debug, Default)]
pub struct PlayHeadDrag {
    previous: Option<f64>,
    active: bool,
}

impl PlayHeadDrag {
    pub fn is_active(&self) -> bool {
        self.active
    }

    /// Captures the position at the start of a press. Returns false when there
    /// is no audio entry to move.
    pub fn begin(&mut self, media: &Media, now: Instant) -> bool {
        if media.playhead_entry().is_none() {
            return false;
        }
        if !self.active {
            self.previous = Some(media.position_at(now));
            self.active = true;
        }
        true
    }

    /// Esc: puts the captured position back and ends the gesture.
    pub fn cancel(&mut self, media: &mut Media, now: Instant) -> bool {
        if !self.active {
            return false;
        }
        if let Some(previous) = self.previous.take() {
            media.seek_audio(previous, now);
        }
        self.active = false;
        true
    }

    /// The pointer was released: keep the new position.
    pub fn finish(&mut self) {
        self.active = false;
        self.previous = None;
    }
}

/// Inverse of the day count used by the time parser (Howard Hinnant's
/// `civil_from_days`).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let day_of_era = z - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_prime + 2) / 5 + 1;
    let month = if month_prime < 10 {
        month_prime + 3
    } else {
        month_prime - 9
    };
    (
        if month <= 2 { year + 1 } else { year },
        month as u32,
        day as u32,
    )
}

/// Formats seconds since the Unix epoch as `YYYY-MM-DDTHH:MM:SSZ` (UTC).
pub fn format_time(seconds: i64) -> String {
    let days = seconds.div_euclid(86_400);
    let rest = seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rest / 3_600,
        (rest % 3_600) / 60,
        rest % 60
    )
}

fn is_media_file(path: &Path) -> bool {
    matches!(
        extension(path).as_deref(),
        Some("jpg" | "jpeg" | "wav" | "flac" | "ogg" | "oga" | "mp3" | "m4a" | "opus")
    )
}

fn extension(path: &Path) -> Option<String> {
    path.extension()
        .map(|extension| extension.to_string_lossy().to_ascii_lowercase())
}

/// Reads one photo or audio file into an entry.
pub fn entry_from_file(path: &Path) -> Result<MediaEntry, String> {
    entry_from_file_at(path, now_seconds())
}

/// Reads one photo or audio file into an entry, using `now` as the last
/// timestamp fallback (seconds since the Unix epoch).
pub fn entry_from_file_at(path: &Path, now: i64) -> Result<MediaEntry, String> {
    let extension = extension(path);
    let mut entry = MediaEntry {
        path: path.to_path_buf(),
        kind: MediaKind::Photo,
        time: None,
        position: None,
        track_position: None,
        offset: None,
        duration: None,
        sync_offset: 0.0,
    };
    match extension.as_deref() {
        Some("jpg" | "jpeg") => {
            let bytes = std::fs::read(path)
                .map_err(|error| format!("Could not read {}: {error}", path.display()))?;
            let exif = read_exif_jpeg(&bytes);
            entry.time = exif.time;
            entry.position = exif.lat.zip(exif.lon);
        }
        Some("wav") => {
            entry.kind = MediaKind::Audio;
            let bytes = std::fs::read(path)
                .map_err(|error| format!("Could not read {}: {error}", path.display()))?;
            let wav = read_wav(&bytes);
            entry.duration = wav.duration;
            entry.time = wav.date.as_deref().and_then(rosm_core::gpx::parse_time);
        }
        Some("flac") => {
            entry.kind = MediaKind::Audio;
            let bytes = std::fs::read(path)
                .map_err(|error| format!("Could not read {}: {error}", path.display()))?;
            let flac = read_flac(&bytes);
            entry.duration = flac.duration;
            entry.time = flac.date.as_deref().and_then(rosm_core::gpx::parse_time);
        }
        Some("ogg" | "oga") => {
            entry.kind = MediaKind::Audio;
        }
        Some(other) if matches!(other, "mp3" | "m4a" | "opus" | "aac") => {
            return Err(format!(
                "{}: no decoder for {} audio (the system players handle WAV, FLAC and OGG)",
                path.display(),
                other.to_ascii_uppercase()
            ));
        }
        _ => {
            return Err(format!(
                "{} is not a photo or audio file",
                path.display()
            ));
        }
    }
    if entry.time.is_none() {
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy())
            .unwrap_or_default();
        entry.time = recording_time(&name, path, now);
    }
    Ok(entry)
}

/// Seconds since the Unix epoch now.
pub fn now_seconds() -> i64 {
    std::time::SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
}

/// The recording start time: the file-name timestamp, then the modification
/// time, then `now`.
pub fn recording_time(name: &str, path: &Path, now: i64) -> Option<i64> {
    time_from_filename(name)
        .or_else(|| modified_time(path))
        .or(Some(now))
}

fn modified_time(path: &Path) -> Option<i64> {
    let modified = std::fs::metadata(path).ok()?.modified().ok()?;
    modified
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|duration| duration.as_secs() as i64)
}

/// Decodes a photo and scales it so its longest side is at most `max` pixels.
pub fn load_scaled_photo(path: &Path, max: u32) -> Result<egui::ColorImage, String> {
    let image = image::open(path)
        .map_err(|error| format!("Could not decode {}: {error}", path.display()))?
        .to_rgba8();
    let (width, height) = image.dimensions();
    if width == 0 || height == 0 {
        return Err(format!("{} is an empty image", path.display()));
    }
    let scale = (max as f32 / width as f32)
        .min(max as f32 / height as f32)
        .min(1.0);
    let scaled = if scale < 1.0 {
        image::imageops::resize(
            &image,
            ((width as f32 * scale) as u32).max(1),
            ((height as f32 * scale) as u32).max(1),
            image::imageops::FilterType::Triangle,
        )
    } else {
        image
    };
    let size = [scaled.width() as usize, scaled.height() as usize];
    Ok(egui::ColorImage::from_rgba_unmultiplied(
        size,
        scaled.as_raw(),
    ))
}

/// The thumbnail image of a photo.
pub fn thumbnail_color_image(path: &Path) -> Result<egui::ColorImage, String> {
    load_scaled_photo(path, THUMBNAIL_MAX)
}

/// The full viewer image of a photo (capped so a huge camera file stays cheap).
pub fn viewer_color_image(path: &Path) -> Result<egui::ColorImage, String> {
    load_scaled_photo(path, VIEWER_MAX)
}

/// Extracts `YYYYMMDD` + `HHMMSS` (adjacent digit runs, any separators) or one
/// 14-digit run from a file name, e.g. `IMG_20261207_143000.jpg`.
pub fn time_from_filename(name: &str) -> Option<i64> {
    let mut runs: Vec<&str> = Vec::new();
    let mut start = None;
    for (index, ch) in name.char_indices() {
        if ch.is_ascii_digit() {
            if start.is_none() {
                start = Some(index);
            }
        } else if let Some(from) = start.take() {
            runs.push(&name[from..index]);
        }
    }
    if let Some(from) = start {
        runs.push(&name[from..]);
    }
    let parse = |date: &str, time: &str| -> Option<i64> {
        let text = format!(
            "{}-{}-{}T{}:{}:{}Z",
            &date[0..4],
            &date[4..6],
            &date[6..8],
            &time[0..2],
            &time[2..4],
            &time[4..6]
        );
        rosm_core::gpx::parse_time(&text)
    };
    // Slide over the digits so `20261207_143000`, `2026-12-07 14.30.00` and
    // one 14-digit run all work; an invalid date/time is rejected by the
    // parser, so a random long number does not match.
    let digits: Vec<char> = runs.iter().flat_map(|run| run.chars()).collect();
    for offset in 0..digits.len().saturating_sub(13) {
        let date: String = digits[offset..offset + 8].iter().collect();
        let time: String = digits[offset + 8..offset + 14].iter().collect();
        if let Some(time) = parse(&date, &time) {
            return Some(time);
        }
    }
    None
}

/// What the EXIF reader keeps: GPS position and capture time.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Exif {
    pub lat: Option<f64>,
    pub lon: Option<f64>,
    pub time: Option<i64>,
}

/// Reads GPS position and time from a JPEG's APP1/EXIF segment. Files without
/// EXIF give the default (all `None`); a broken segment never panics.
pub fn read_exif_jpeg(bytes: &[u8]) -> Exif {
    if bytes.len() < 4 || bytes[0] != 0xFF || bytes[1] != 0xD8 {
        return Exif::default();
    }
    let mut pos = 2;
    while pos + 4 <= bytes.len() {
        if bytes[pos] != 0xFF {
            break;
        }
        let marker = bytes[pos + 1];
        if marker == 0xD8 || marker == 0x01 || (0xD0..=0xD7).contains(&marker) {
            pos += 2;
            continue;
        }
        if marker == 0xDA {
            break;
        }
        let length = usize::from(u16::from_be_bytes([bytes[pos + 2], bytes[pos + 3]]));
        if length < 2 || pos + 2 + length > bytes.len() {
            break;
        }
        let data = &bytes[pos + 4..pos + 2 + length];
        if marker == 0xE1
            && let Some(tiff) = data.strip_prefix(b"Exif\0\0")
        {
            return parse_exif_tiff(tiff);
        }
        pos += 2 + length;
    }
    Exif::default()
}

/// What the WAV reader keeps.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WavInfo {
    pub duration: Option<f64>,
    /// A date string from the `LIST/INFO` comment, when present.
    pub date: Option<String>,
}

/// Reads the duration and an optional date from a RIFF/WAVE file.
pub fn read_wav(bytes: &[u8]) -> WavInfo {
    let mut info = WavInfo::default();
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return info;
    }
    let mut byte_rate = None;
    let mut data_size = None;
    let mut pos = 12;
    while pos + 8 <= bytes.len() {
        let id = &bytes[pos..pos + 4];
        let size = u32::from_le_bytes([
            bytes[pos + 4],
            bytes[pos + 5],
            bytes[pos + 6],
            bytes[pos + 7],
        ]) as usize;
        let data_start = pos + 8;
        let data_end = data_start.saturating_add(size).min(bytes.len());
        let data = &bytes[data_start..data_end];
        match id {
            b"fmt " if data.len() >= 12 => {
                byte_rate = Some(u32::from_le_bytes([
                    data[8], data[9], data[10], data[11],
                ]));
            }
            b"data" => data_size = Some(data.len()),
            b"LIST" if data.starts_with(b"INFO") => {
                let mut sub = 4;
                while sub + 8 <= data.len() {
                    let sub_id = &data[sub..sub + 4];
                    let sub_size = u32::from_le_bytes([
                        data[sub + 4],
                        data[sub + 5],
                        data[sub + 6],
                        data[sub + 7],
                    ]) as usize;
                    let text_start = sub + 8;
                    let text_end = text_start.saturating_add(sub_size).min(data.len());
                    if matches!(sub_id, b"ICRD" | b"IDIT") {
                        let text = String::from_utf8_lossy(&data[text_start..text_end])
                            .trim_matches('\0')
                            .trim()
                            .to_owned();
                        if !text.is_empty() {
                            info.date = Some(text);
                        }
                    }
                    sub = text_start + sub_size + (sub_size & 1);
                }
            }
            _ => {}
        }
        pos = data_start + size + (size & 1);
    }
    if let (Some(byte_rate), Some(data_size)) = (byte_rate, data_size)
        && byte_rate > 0
    {
        info.duration = Some(data_size as f64 / f64::from(byte_rate));
    }
    info
}

/// What the FLAC reader keeps.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FlacInfo {
    pub duration: Option<f64>,
    /// A date string from the Vorbis comment, when present.
    pub date: Option<String>,
}

/// Reads the duration from the FLAC STREAMINFO block and an optional date from
/// the Vorbis comment. A truncated or foreign file gives the default.
pub fn read_flac(bytes: &[u8]) -> FlacInfo {
    let mut info = FlacInfo::default();
    if bytes.len() < 8 || &bytes[0..4] != b"fLaC" {
        return info;
    }
    let mut pos = 4;
    loop {
        if pos + 4 > bytes.len() {
            break;
        }
        let header = bytes[pos];
        let last = header & 0x80 != 0;
        let block_type = header & 0x7F;
        let length =
            (usize::from(bytes[pos + 1]) << 16)
                | (usize::from(bytes[pos + 2]) << 8)
                | usize::from(bytes[pos + 3]);
        let start = pos + 4;
        let end = start.saturating_add(length).min(bytes.len());
        let data = &bytes[start..end];
        match block_type {
            0 if data.len() >= 18 => {
                // STREAMINFO: 20 bits sample rate, 3 channels, 5 bits per
                // sample, 36 bits total samples, packed big-endian.
                let packed = u64::from_be_bytes([
                    data[10], data[11], data[12], data[13], data[14], data[15],
                    data[16], data[17],
                ]);
                let sample_rate = packed >> 44;
                let total_samples = packed & 0x0000_000F_FFFF_FFFF;
                if sample_rate > 0 && total_samples > 0 {
                    info.duration = Some(total_samples as f64 / sample_rate as f64);
                }
            }
            4 => {
                if let Some(date) = vorbis_date(data) {
                    info.date = Some(date);
                }
            }
            _ => {}
        }
        if last {
            break;
        }
        pos = start + length;
    }
    info
}

/// The `DATE=` field of a Vorbis comment block.
fn vorbis_date(data: &[u8]) -> Option<String> {
    let read_u32 = |at: usize| -> Option<usize> {
        let bytes = data.get(at..at + 4)?;
        Some(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize)
    };
    let vendor = read_u32(0)?;
    let mut pos = 4 + vendor;
    let count = read_u32(pos)?;
    pos += 4;
    for _ in 0..count {
        let length = read_u32(pos)?;
        pos += 4;
        let comment = data.get(pos..pos + length)?;
        pos += length;
        if let Some(value) = comment.strip_prefix(b"DATE=") {
            let text = String::from_utf8_lossy(value).trim().to_owned();
            if !text.is_empty() {
                return Some(text);
            }
        }
    }
    None
}

/// One timed point of a track segment or route.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TimedPoint {
    pub time: i64,
    pub lat: f64,
    pub lon: f64,
}

/// Collects the timed points of every track segment and route, sorted by time.
pub fn timed_points(gpx: &Gpx) -> Vec<TimedPoint> {
    let mut points: Vec<TimedPoint> = gpx
        .tracks
        .iter()
        .flat_map(|track| track.segments.iter())
        .flatten()
        .chain(gpx.routes.iter().flat_map(|route| route.points.iter()))
        .filter_map(|point| {
            point.time.map(|time| TimedPoint {
                time,
                lat: point.lat,
                lon: point.lon,
            })
        })
        .collect();
    points.sort_by_key(|point| point.time);
    points.dedup_by_key(|point| point.time);
    points
}

/// Interpolates the track position at `time`: the exact point, the linear
/// interpolation between the two bracketing points, or the nearest end point
/// outside the track (with the time difference as offset).
pub fn interpolate(points: &[TimedPoint], time: i64) -> Option<((f64, f64), f64)> {
    interpolate_at(points, time as f64)
}

/// [`interpolate`] with a fractional time, so a play head driven by the
/// playback clock moves smoothly instead of jumping once per second.
pub fn interpolate_at(points: &[TimedPoint], time: f64) -> Option<((f64, f64), f64)> {
    let first = *points.first()?;
    if !time.is_finite() {
        return None;
    }
    if time <= first.time as f64 {
        return Some(((first.lat, first.lon), time - first.time as f64));
    }
    let last = points[points.len() - 1];
    if time >= last.time as f64 {
        return Some(((last.lat, last.lon), time - last.time as f64));
    }
    let index = points.partition_point(|point| (point.time as f64) <= time);
    let a = points[index - 1];
    let b = points[index];
    let span = (b.time - a.time) as f64;
    let fraction = if span > 0.0 {
        (time - a.time as f64) / span
    } else {
        0.0
    };
    Some((
        (
            a.lat + (b.lat - a.lat) * fraction,
            a.lon + (b.lon - a.lon) * fraction,
        ),
        0.0,
    ))
}

/// The track time of the point on the `points` polyline nearest to
/// `(lat, lon)`, interpolated along the segment. A click far from the track
/// still maps to its nearest point; an empty track has none.
pub fn nearest_track_time(points: &[TimedPoint], lat: f64, lon: f64) -> Option<i64> {
    let first = points.first()?;
    if points.len() == 1 {
        return Some(first.time);
    }
    // A local equirectangular plane in metres around the click is enough for
    // nearest-point distances at track scale.
    let metres_per_degree_lat = 111_320.0;
    let metres_per_degree_lon = 111_320.0 * lat.to_radians().cos().max(0.01);
    let xy = |point: TimedPoint| {
        (
            (point.lon - lon) * metres_per_degree_lon,
            (point.lat - lat) * metres_per_degree_lat,
        )
    };
    let mut best: Option<(f64, f64)> = None;
    for pair in points.windows(2) {
        let (ax, ay) = xy(pair[0]);
        let (bx, by) = xy(pair[1]);
        let (dx, dy) = (bx - ax, by - ay);
        let length_squared = dx * dx + dy * dy;
        let fraction = if length_squared > 0.0 {
            (-(ax * dx + ay * dy) / length_squared).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let (px, py) = (ax + dx * fraction, ay + dy * fraction);
        let distance_squared = px * px + py * py;
        if best.is_none_or(|(best, _)| distance_squared < best) {
            let time = pair[0].time as f64
                + (pair[1].time - pair[0].time) as f64 * fraction;
            best = Some((distance_squared, time));
        }
    }
    best.map(|(_, time)| time.round() as i64)
}

/// The playback position in seconds for a track time:
/// `track_time - entry_time - sync_offset`, clamped to `[0, duration]`.
/// This is the inverse of the play-head mapping in [`Media::playhead_position`].
pub fn playhead_offset(
    entry_time: i64,
    sync_offset: f64,
    track_time: i64,
    duration: Option<f64>,
) -> f64 {
    clamp_position((track_time - entry_time) as f64 - sync_offset, duration)
}

// ---------------------------------------------------------------------------
// EXIF/TIFF
// ---------------------------------------------------------------------------

struct Tiff<'a> {
    data: &'a [u8],
    little: bool,
}

#[derive(Clone, Copy)]
struct Entry {
    tag: u16,
    entry_type: u16,
    count: u32,
    /// The 4 raw value bytes as stored in the entry.
    value: [u8; 4],
    /// Where the 12-byte entry starts, so inline values can be read back.
    offset: usize,
}

impl Tiff<'_> {
    fn u16(&self, at: usize) -> Option<u16> {
        let bytes = self.data.get(at..at + 2)?;
        Some(if self.little {
            u16::from_le_bytes([bytes[0], bytes[1]])
        } else {
            u16::from_be_bytes([bytes[0], bytes[1]])
        })
    }

    fn u32(&self, at: usize) -> Option<u32> {
        let bytes = self.data.get(at..at + 4)?;
        Some(if self.little {
            u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
        } else {
            u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
        })
    }

    fn entries(&self, ifd: usize) -> Option<Vec<Entry>> {
        let count = usize::from(self.u16(ifd)?);
        if ifd + 2 + count * 12 > self.data.len() {
            return None;
        }
        let mut entries = Vec::with_capacity(count);
        for index in 0..count {
            let at = ifd + 2 + index * 12;
            let tag = self.u16(at)?;
            let entry_type = self.u16(at + 2)?;
            let count = self.u32(at + 4)?;
            let value = self.data.get(at + 8..at + 12)?;
            entries.push(Entry {
                tag,
                entry_type,
                count,
                value: [value[0], value[1], value[2], value[3]],
                offset: at,
            });
        }
        Some(entries)
    }

    fn find<'e>(&self, entries: &'e [Entry], tag: u16) -> Option<&'e Entry> {
        entries.iter().find(|entry| entry.tag == tag)
    }

    fn type_size(&self, entry_type: u16) -> Option<usize> {
        match entry_type {
            1 | 2 | 7 => Some(1),
            3 => Some(2),
            4 | 9 => Some(4),
            5 | 10 => Some(8),
            _ => None,
        }
    }

    fn value_bytes(&self, entry: &Entry) -> Option<&[u8]> {
        let size = self.type_size(entry.entry_type)? * entry.count as usize;
        if size <= 4 {
            self.data.get(entry.offset + 8..entry.offset + 8 + size)
        } else {
            let offset = if self.little {
                u32::from_le_bytes(entry.value)
            } else {
                u32::from_be_bytes(entry.value)
            } as usize;
            self.data.get(offset..offset + size)
        }
    }

    fn ascii(&self, entry: &Entry) -> Option<String> {
        let bytes = self.value_bytes(entry)?;
        let end = bytes.iter().position(|byte| *byte == 0).unwrap_or(bytes.len());
        Some(String::from_utf8_lossy(&bytes[..end]).trim().to_owned())
    }

    fn rationals(&self, entry: &Entry) -> Option<Vec<f64>> {
        let bytes = self.value_bytes(entry)?;
        let count = entry.count as usize;
        let mut values = Vec::with_capacity(count);
        for index in 0..count {
            let at = index * 8;
            let numerator = if self.little {
                u32::from_le_bytes(bytes[at..at + 4].try_into().ok()?)
            } else {
                u32::from_be_bytes(bytes[at..at + 4].try_into().ok()?)
            };
            let denominator = if self.little {
                u32::from_le_bytes(bytes[at + 4..at + 8].try_into().ok()?)
            } else {
                u32::from_be_bytes(bytes[at + 4..at + 8].try_into().ok()?)
            };
            if denominator == 0 {
                return None;
            }
            values.push(f64::from(numerator) / f64::from(denominator));
        }
        Some(values)
    }

    fn long_value(&self, entry: &Entry) -> Option<u32> {
        if entry.count != 1 || entry.entry_type != 4 {
            return None;
        }
        Some(if self.little {
            u32::from_le_bytes(entry.value)
        } else {
            u32::from_be_bytes(entry.value)
        })
    }
}

fn parse_exif_tiff(tiff: &[u8]) -> Exif {
    let little = match tiff.get(0..2) {
        Some(b"II") => true,
        Some(b"MM") => false,
        _ => return Exif::default(),
    };
    let tiff = Tiff { data: tiff, little };
    let Some(magic) = tiff.u16(2) else {
        return Exif::default();
    };
    if magic != 42 {
        return Exif::default();
    }
    let Some(ifd0_offset) = tiff.u32(4) else {
        return Exif::default();
    };
    let Some(ifd0) = tiff.entries(ifd0_offset as usize) else {
        return Exif::default();
    };
    let mut exif = Exif::default();
    let mut gps_offset = None;
    let mut exif_offset = None;
    for entry in &ifd0 {
        match entry.tag {
            0x8825 => gps_offset = tiff.long_value(entry),
            0x8769 => exif_offset = tiff.long_value(entry),
            _ => {}
        }
    }
    let mut exif_time = None;
    let mut exif_offset_time = None;
    if let Some(offset) = exif_offset
        && let Some(entries) = tiff.entries(offset as usize)
    {
        for entry in &entries {
            match entry.tag {
                0x9003 => exif_time = tiff.ascii(entry),
                0x9011 => exif_offset_time = tiff.ascii(entry),
                _ => {}
            }
        }
    }
    let mut gps_time = None;
    if let Some(offset) = gps_offset
        && let Some(entries) = tiff.entries(offset as usize)
    {
        let mut lat_ref = None;
        let mut lon_ref = None;
        let mut lat = None;
        let mut lon = None;
        let mut date = None;
        let mut clock = None;
        for entry in &entries {
            match entry.tag {
                0x0001 => lat_ref = tiff.ascii(entry),
                0x0002 => lat = tiff.rationals(entry),
                0x0003 => lon_ref = tiff.ascii(entry),
                0x0004 => lon = tiff.rationals(entry),
                0x0007 => clock = tiff.rationals(entry),
                0x001D => date = tiff.ascii(entry),
                _ => {}
            }
        }
        if let (Some([degrees, minutes, seconds]), Some(reference)) = (
            lat.and_then(|values| -> Option<[f64; 3]> { values.get(0..3)?.try_into().ok() }),
            lat_ref,
        ) {
            let mut value = degrees + minutes / 60.0 + seconds / 3600.0;
            if reference.eq_ignore_ascii_case("S") {
                value = -value;
            }
            exif.lat = Some(value);
        }
        if let (Some([degrees, minutes, seconds]), Some(reference)) = (
            lon.and_then(|values| -> Option<[f64; 3]> { values.get(0..3)?.try_into().ok() }),
            lon_ref,
        ) {
            let mut value = degrees + minutes / 60.0 + seconds / 3600.0;
            if reference.eq_ignore_ascii_case("W") {
                value = -value;
            }
            exif.lon = Some(value);
        }
        if let (Some(date), Some(clock)) = (date, clock)
            && clock.len() >= 3
        {
            let text = format!(
                "{}T{:02}:{:02}:{:02}Z",
                date.replace(':', "-"),
                clock[0] as i64,
                clock[1] as i64,
                clock[2] as i64
            );
            gps_time = rosm_core::gpx::parse_time(&text);
        }
    }
    exif.time = gps_time.or_else(|| {
        let text = exif_time?;
        let mut normalized = text.replacen(' ', "T", 1);
        normalized = normalized
            .get(0..10)
            .map(|date| format!("{}{}", date.replace(':', "-"), &normalized[10..]))
            .unwrap_or(normalized);
        if let Some(offset) = exif_offset_time.filter(|offset| !offset.is_empty()) {
            normalized.push_str(&offset);
        }
        rosm_core::gpx::parse_time(&normalized)
    });
    exif
}

impl crate::app::RosmApp {
    /// Opens the photos/audio window.
    pub fn open_media_dialog(&mut self) {
        self.media.open = true;
        self.media.error = None;
    }

    /// Imports the path typed in the photos/audio window.
    pub fn import_media_path(&mut self) {
        let path = PathBuf::from(self.media.path_input.trim());
        if path.as_os_str().is_empty() {
            self.media.error = Some("Enter a file or folder path".to_owned());
            return;
        }
        match self.media.import_path(&path) {
            Ok(count) => {
                self.media.error = None;
                // Place new markers right away: on the track when a GPX
                // layer is visible, otherwise at the map centre.
                let gpx = self.visible_gpx();
                let center = (self.map.center_lat, self.map.center_lon);
                self.media.place_entries(gpx.as_ref(), center);
                self.shell.set_status(self.shell.tf("Imported {0} photo/audio file(s)", &[&count]));
            }
            Err(error) => self.media.error = Some(error),
        }
    }

    /// The first visible GPX layer's track, when there is one.
    fn visible_gpx(&self) -> Option<rosm_core::gpx::Gpx> {
        self.layers.items.iter().find_map(|layer| match layer {
            crate::layers::Layer::Gpx(gpx) if gpx.visible => Some(gpx.gpx.clone()),
            _ => None,
        })
    }

    /// Correlates every timed entry with the first visible GPX track, or
    /// places the markers at the map centre when there is no track.
    pub fn correlate_media(&mut self) {
        let gpx = self.visible_gpx();
        let center = (self.map.center_lat, self.map.center_lon);
        let placed = self.media.place_entries(gpx.as_ref(), center);
        if gpx.is_some() {
            self.shell.set_status(self.shell.tf("Correlated {0} photo/audio marker(s) with the GPX track", &[&placed]));
        } else {
            self.shell.set_status(self.shell.tf("Placed {0} marker(s) at the map centre (no GPX track)", &[&placed]));
        }
    }

    /// Selects the media marker under the pointer; returns whether one was hit.
    pub fn select_media_at(&mut self, rect: egui::Rect, pos: egui::Pos2) -> bool {
        let Some(index) = self.media.hit_test(&self.map, rect, pos) else {
            return false;
        };
        self.media.selected = Some(index);
        let entry = &self.media.entries[index];
        let time = entry
            .time
            .map(format_time)
            .unwrap_or_else(|| "no time".to_owned());
        let kind = entry.kind;
        let name = entry.name();
        if kind == MediaKind::Photo {
            self.media.open_viewer(index);
            self.shell.set_status(self.shell.tf("Photo {0} ({1})", &[&name, &time]));
        } else {
            self.media.select_audio(index);
            self.shell.set_status(self.shell.tf("Audio {0} ({1}); use the audio window to play it", &[&name, &time]));
        }
        true
    }

    /// Moves the play head to the nearest track point under a map position
    /// (the PlayHeadDragMode gesture) and reports it in the status bar.
    pub fn move_playhead_to(&mut self, lat: f64, lon: f64) -> bool {
        let now = Instant::now();
        let gpx = self.visible_gpx();
        match self.media.seek_to_map_position(gpx.as_ref(), lat, lon, now) {
            Some(seconds) => {
                let text = crate::audio::format_clock(seconds);
                self.shell
                    .set_status(self.shell.tf("Play head at {0}", &[&text]));
                true
            }
            None => {
                self.shell.set_status(
                    self.shell
                        .t("Select an audio recording and load a timed GPX track first"),
                );
                false
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filename_times_are_recognized() {
        let expected =
            rosm_core::gpx::parse_time("2026-12-07T14:30:00Z").unwrap();
        assert_eq!(
            time_from_filename("IMG_20261207_143000.jpg"),
            Some(expected)
        );
        assert_eq!(
            time_from_filename("2026-12-07 14.30.00.wav"),
            Some(expected)
        );
        assert_eq!(
            time_from_filename("rec_20261207143000.wav"),
            Some(expected)
        );
        assert_eq!(time_from_filename("holiday.jpg"), None);
    }

    #[test]
    fn times_format_back_to_iso() {
        for text in [
            "2026-12-07T14:30:00Z",
            "1970-01-01T00:00:00Z",
            "2000-02-29T23:59:59Z",
        ] {
            let time = rosm_core::gpx::parse_time(text).unwrap();
            assert_eq!(format_time(time), text);
        }
    }

    #[test]
    fn wav_header_gives_duration_and_date() {
        let mut wav = Vec::new();
        wav.extend(b"RIFF");
        wav.extend(0u32.to_le_bytes());
        wav.extend(b"WAVE");
        wav.extend(b"fmt ");
        wav.extend(16u32.to_le_bytes());
        wav.extend(1u16.to_le_bytes()); // PCM
        wav.extend(1u16.to_le_bytes()); // mono
        wav.extend(8000u32.to_le_bytes()); // sample rate
        wav.extend(16000u32.to_le_bytes()); // byte rate
        wav.extend(2u16.to_le_bytes());
        wav.extend(16u16.to_le_bytes());
        wav.extend(b"LIST");
        let date = b"2026-12-07T14:30:00Z\0";
        let mut info = b"INFOICRD".to_vec();
        info.extend((date.len() as u32).to_le_bytes());
        info.extend(date);
        wav.extend((info.len() as u32).to_le_bytes());
        wav.extend(&info);
        if info.len() % 2 == 1 {
            wav.push(0);
        }
        wav.extend(b"data");
        wav.extend(32000u32.to_le_bytes());
        wav.extend(vec![0u8; 32000]);
        let info = read_wav(&wav);
        assert_eq!(info.duration, Some(2.0));
        assert_eq!(info.date.as_deref(), Some("2026-12-07T14:30:00Z"));
        assert!(read_wav(b"not a wav").duration.is_none());
    }

    #[test]
    fn interpolation_follows_the_track_by_time() {
        let points = vec![
            TimedPoint {
                time: 100,
                lat: 0.0,
                lon: 0.0,
            },
            TimedPoint {
                time: 200,
                lat: 10.0,
                lon: 20.0,
            },
        ];
        assert_eq!(interpolate(&points, 100).unwrap().0, (0.0, 0.0));
        let ((lat, lon), offset) = interpolate(&points, 150).unwrap();
        assert!((lat - 5.0).abs() < 1e-9);
        assert!((lon - 10.0).abs() < 1e-9);
        assert_eq!(offset, 0.0);
        let ((lat, _), offset) = interpolate(&points, 50).unwrap();
        assert_eq!(lat, 0.0);
        assert_eq!(offset, -50.0);
        assert!(interpolate(&[], 1).is_none());
    }

    #[test]
    fn correlation_places_untagged_photos_on_the_track() {
        let gpx = rosm_core::gpx::parse(
            r#"<gpx><trk><trkseg>
              <trkpt lat="0" lon="0"><time>2026-12-07T10:00:00Z</time></trkpt>
              <trkpt lat="0.002" lon="0.002"><time>2026-12-07T10:00:10Z</time></trkpt>
            </trkseg></trk></gpx>"#,
        );
        let mut media = Media::default();
        media.entries.push(MediaEntry {
            path: PathBuf::from("audio.wav"),
            kind: MediaKind::Audio,
            time: rosm_core::gpx::parse_time("2026-12-07T10:00:05Z"),
            position: None,
            track_position: None,
            offset: None,
            duration: Some(1.0),
            sync_offset: 0.0,
        });
        assert_eq!(media.correlate(&gpx), 1);
        let entry = &media.entries[0];
        let (lat, lon) = entry.position.unwrap();
        assert!((lat - 0.001).abs() < 1e-9);
        assert!((lon - 0.001).abs() < 1e-9);
        assert_eq!(entry.offset, Some(0.0));
    }

    /// Builds a little-endian TIFF for the EXIF tests: IFD0 with an optional
    /// GPS IFD and Exif IFD, and the data pool after the IFDs.
    fn build_tiff(gps: bool, exif_datetime: Option<&str>) -> Vec<u8> {
        struct Ifd {
            entries: Vec<(u16, u16, u32, Vec<u8>)>,
        }
        let mut ifd0 = Ifd { entries: Vec::new() };
        let mut gps_ifd = Ifd { entries: Vec::new() };
        let mut exif_ifd = Ifd { entries: Vec::new() };
        let rational = |values: &[(u32, u32)]| -> Vec<u8> {
            values
                .iter()
                .flat_map(|(numerator, denominator)| {
                    [numerator.to_le_bytes(), denominator.to_le_bytes()].concat()
                })
                .collect()
        };
        if gps {
            gps_ifd.entries.push((0x0001, 2, 2, b"N\0".to_vec()));
            gps_ifd.entries.push((
                0x0002,
                5,
                3,
                rational(&[(52, 1), (30, 1), (0, 1)]),
            ));
            gps_ifd.entries.push((0x0003, 2, 2, b"E\0".to_vec()));
            gps_ifd.entries.push((
                0x0004,
                5,
                3,
                rational(&[(8, 1), (15, 1), (0, 1)]),
            ));
            gps_ifd.entries.push((
                0x0007,
                5,
                3,
                rational(&[(10, 1), (30, 1), (0, 1)]),
            ));
            gps_ifd
                .entries
                .push((0x001D, 2, 11, b"2026:12:07\0".to_vec()));
        }
        if let Some(datetime) = exif_datetime {
            let mut text = datetime.as_bytes().to_vec();
            text.push(0);
            let count = text.len() as u32;
            exif_ifd.entries.push((0x9003, 2, count, text));
        }
        // Header, then IFD0, GPS IFD, Exif IFD, then the data pool. The
        // pointer entries of IFD0 are added after the offsets are known, so
        // its size is computed from how many pointers there will be.
        let ifd0_offset = 8;
        let ifd0_count = usize::from(gps) + usize::from(exif_datetime.is_some());
        let gps_offset = ifd0_offset + 2 + ifd0_count * 12 + 4;
        let exif_offset = gps_offset + 2 + gps_ifd.entries.len() * 12 + 4;
        let mut pool_offset = exif_offset + 2 + exif_ifd.entries.len() * 12 + 4;
        if gps {
            ifd0
                .entries
                .push((0x8825, 4, 1, (gps_offset as u32).to_le_bytes().to_vec()));
        }
        if exif_datetime.is_some() {
            ifd0
                .entries
                .push((0x8769, 4, 1, (exif_offset as u32).to_le_bytes().to_vec()));
        }
        let mut out = Vec::new();
        out.extend(b"II");
        out.extend(42u16.to_le_bytes());
        out.extend((ifd0_offset as u32).to_le_bytes());
        let mut pool: Vec<u8> = Vec::new();
        for ifd in [&ifd0, &gps_ifd, &exif_ifd] {
            out.extend((ifd.entries.len() as u16).to_le_bytes());
            for (tag, entry_type, count, data) in &ifd.entries {
                out.extend(tag.to_le_bytes());
                out.extend(entry_type.to_le_bytes());
                out.extend(count.to_le_bytes());
                if data.len() <= 4 {
                    let mut inline = data.clone();
                    inline.resize(4, 0);
                    out.extend(inline);
                } else {
                    out.extend((pool_offset as u32 + pool.len() as u32).to_le_bytes());
                    pool.extend(data);
                    if pool.len() % 2 == 1 {
                        pool.push(0);
                    }
                }
            }
            out.extend(0u32.to_le_bytes());
        }
        out.extend(pool);
        out
    }

    fn jpeg_with(tiff: &[u8]) -> Vec<u8> {
        let mut jpeg = vec![0xFF, 0xD8, 0xFF, 0xE1];
        let length = 2 + 6 + tiff.len();
        jpeg.extend((length as u16).to_be_bytes());
        jpeg.extend(b"Exif\0\0");
        jpeg.extend(tiff);
        jpeg.extend([0xFF, 0xD9]);
        jpeg
    }

    #[test]
    fn exif_gps_and_time_are_read() {
        let jpeg = jpeg_with(&build_tiff(true, Some("2026:12:07 09:00:00")));
        let exif = read_exif_jpeg(&jpeg);
        let lat = exif.lat.unwrap();
        let lon = exif.lon.unwrap();
        assert!((lat - 52.5).abs() < 1e-9);
        assert!((lon - 8.25).abs() < 1e-9);
        // The GPS clock wins over DateTimeOriginal.
        assert_eq!(
            exif.time,
            rosm_core::gpx::parse_time("2026-12-07T10:30:00Z")
        );
    }

    #[test]
    fn exif_datetime_original_is_the_fallback() {
        let jpeg = jpeg_with(&build_tiff(false, Some("2026:12:07 09:00:00")));
        let exif = read_exif_jpeg(&jpeg);
        assert_eq!(exif.lat, None);
        assert_eq!(
            exif.time,
            rosm_core::gpx::parse_time("2026-12-07T09:00:00Z")
        );
    }

    #[test]
    fn non_jpeg_and_broken_exif_do_not_panic() {
        assert_eq!(read_exif_jpeg(b""), Exif::default());
        assert_eq!(read_exif_jpeg(b"not a jpeg"), Exif::default());
        let mut broken = vec![0xFF, 0xD8, 0xFF, 0xE1, 0, 12];
        broken.extend(b"Exif\0\0II*\0");
        assert_eq!(read_exif_jpeg(&broken), Exif::default());
    }

    #[test]
    fn fixture_photo_decodes_and_shows_its_exif() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/photo.jpg");
        let entry = entry_from_file(&path).expect("fixture photo imports");
        assert_eq!(entry.kind, MediaKind::Photo);
        let (lat, lon) = entry.position.expect("fixture has GPS");
        assert!((lat - 52.9008).abs() < 1e-6, "{lat}");
        assert!((lon - 8.4056).abs() < 1e-6, "{lon}");
        assert_eq!(
            entry.time,
            rosm_core::gpx::parse_time("2026-12-07T10:30:00Z")
        );

        let thumbnail = thumbnail_color_image(&path).expect("thumbnail decodes");
        assert!(thumbnail.size()[0] <= THUMBNAIL_MAX as usize);
        assert!(thumbnail.size()[1] <= THUMBNAIL_MAX as usize);
        assert!(thumbnail.size()[0] > 0 && thumbnail.size()[1] > 0);
        let viewer = viewer_color_image(&path).expect("viewer image decodes");
        assert!(viewer.size()[0] > thumbnail.size()[0]);
        assert!(viewer.size()[0] <= VIEWER_MAX as usize);
    }

    #[test]
    fn removing_an_entry_keeps_the_thumbnail_vector_in_step() {
        let mut media = Media::default();
        for name in ["a.jpg", "b.wav"] {
            media.entries.push(MediaEntry {
                path: PathBuf::from(name),
                kind: if name.ends_with("jpg") {
                    MediaKind::Photo
                } else {
                    MediaKind::Audio
                },
                time: None,
                position: None,
                track_position: None,
                offset: None,
                duration: None,
                sync_offset: 0.0,
            });
        }
        media.thumbnails = vec![Thumbnail::Failed, Thumbnail::Failed];
        media.viewer = Some(1);
        media.remove(0);
        assert_eq!(media.entries.len(), 1);
        assert_eq!(media.thumbnails.len(), 1);
        assert_eq!(media.viewer, Some(0));
    }

    #[test]
    fn markers_hit_test_on_the_map() {
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0));
        let mut map = MapView::default();
        map.fit_bounds(rect, 52.9, 8.4, 52.92, 8.42);
        let mut media = Media {
            visible: true,
            ..Media::default()
        };
        media.entries.push(MediaEntry {
            path: PathBuf::from("photo.jpg"),
            kind: MediaKind::Photo,
            time: None,
            position: Some((52.91, 8.41)),
            track_position: None,
            offset: None,
            duration: None,
            sync_offset: 0.0,
        });
        let marker = map.screen_pos(rect, 52.91, 8.41);
        assert_eq!(media.hit_test(&map, rect, marker), Some(0));
        assert_eq!(
            media.hit_test(&map, rect, marker + egui::vec2(40.0, 0.0)),
            None
        );
        media.visible = false;
        assert_eq!(media.hit_test(&map, rect, marker), None);
    }

    #[test]
    fn importing_a_file_reads_its_time() {
        let path = std::env::temp_dir().join("rosm_media_import_20261207_143000.wav");
        let mut wav = Vec::new();
        wav.extend(b"RIFF");
        wav.extend(0u32.to_le_bytes());
        wav.extend(b"WAVE");
        wav.extend(b"fmt ");
        wav.extend(16u32.to_le_bytes());
        wav.extend(1u16.to_le_bytes());
        wav.extend(1u16.to_le_bytes());
        wav.extend(8000u32.to_le_bytes());
        wav.extend(16000u32.to_le_bytes());
        wav.extend(2u16.to_le_bytes());
        wav.extend(16u16.to_le_bytes());
        wav.extend(b"data");
        wav.extend(16000u32.to_le_bytes());
        wav.extend(vec![0u8; 16000]);
        std::fs::write(&path, &wav).unwrap();
        let mut media = Media::default();
        media.default_sync_offset = 2.5;
        assert_eq!(media.import_path(&path).unwrap(), 1);
        assert_eq!(media.entries.len(), 1);
        assert_eq!(media.entries[0].kind, MediaKind::Audio);
        assert_eq!(media.entries[0].duration, Some(1.0));
        // A new recording starts with the configured default offset.
        assert_eq!(media.entries[0].sync_offset, 2.5);
        assert_eq!(
            media.entries[0].time,
            rosm_core::gpx::parse_time("2026-12-07T14:30:00Z")
        );
        media.remove(0);
        assert!(media.entries.is_empty());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn recording_times_use_the_name_then_the_mtime_then_now() {
        // The JOSM convention is timezone-less: it is read as UTC so the
        // result does not depend on the machine's zone.
        let expected = rosm_core::gpx::parse_time("2026-12-07T14:30:00Z").unwrap();
        assert_eq!(
            time_from_filename("2026-12-07_14-30-00.wav"),
            Some(expected)
        );
        assert_eq!(time_from_filename("not-a-recording.wav"), None);
        assert_eq!(time_from_filename("2026-13-40_14-30-00.wav"), None);
        assert_eq!(
            recording_time("2026-12-07_14-30-00.wav", Path::new("/missing"), 7),
            Some(expected)
        );

        let path = std::env::temp_dir().join(format!(
            "rosm-media-mtime-{}-{:?}.wav",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::write(&path, b"RIFF").unwrap();
        let mtime = recording_time("no time here.wav", &path, 7).unwrap();
        assert_ne!(mtime, 7, "the modification time wins over now");
        let _ = std::fs::remove_file(&path);

        // A missing file with no timestamp falls back to now.
        assert_eq!(
            recording_time("no time here.wav", Path::new("/missing"), 7),
            Some(7)
        );
    }

    #[test]
    fn flac_streaminfo_gives_the_duration_and_the_comment_a_date() {
        let mut flac = b"fLaC".to_vec();
        // STREAMINFO: 44_100 Hz, 88_200 samples (2 s).
        flac.push(0x00); // not last, type 0
        flac.extend([0, 0, 34]);
        let mut streaminfo = vec![0u8; 34];
        let packed = ((44_100u64) << 44) | 88_200;
        streaminfo[10..18].copy_from_slice(&packed.to_be_bytes());
        flac.extend(&streaminfo);
        // Vorbis comment with one DATE field.
        let date = b"DATE=2026-12-07T14:30:00Z";
        let vendor = b"rosm";
        let mut comment = Vec::new();
        comment.extend((vendor.len() as u32).to_le_bytes());
        comment.extend(vendor);
        comment.extend(1u32.to_le_bytes());
        comment.extend((date.len() as u32).to_le_bytes());
        comment.extend(date);
        flac.push(0x84); // last, type 4
        let length = comment.len() as u32;
        flac.extend([(length >> 16) as u8, (length >> 8) as u8, length as u8]);
        flac.extend(&comment);

        let info = read_flac(&flac);
        assert_eq!(info.duration, Some(2.0));
        assert_eq!(info.date.as_deref(), Some("2026-12-07T14:30:00Z"));
        assert_eq!(read_flac(b"not flac"), FlacInfo::default());
        assert_eq!(read_flac(b"fLaC"), FlacInfo::default());
    }

    /// A spawner that fails the test if a player is started.
    struct PanicSpawner;

    impl Spawner for PanicSpawner {
        fn spawn(
            &self,
            _player: &PlayerBin,
            _path: &Path,
            _start: f64,
        ) -> Result<Box<dyn crate::audio::ChildProcess>, String> {
            panic!("a player must not spawn when no decoder is installed")
        }
    }

    fn audio_entry(path: &str, time: Option<i64>, duration: Option<f64>) -> MediaEntry {
        MediaEntry {
            path: PathBuf::from(path),
            kind: MediaKind::Audio,
            time,
            position: None,
            track_position: None,
            offset: None,
            duration,
            sync_offset: 0.0,
        }
    }

    #[test]
    fn a_missing_player_reports_a_status_instead_of_panicking() {
        let now = Instant::now();
        let mut media = Media::default();
        media.entries.push(audio_entry("rec.wav", None, Some(2.0)));
        let error = media
            .play_audio_with(0, &[], &PanicSpawner, now)
            .unwrap_err();
        assert!(error.contains("Cannot play WAV"), "{error}");
        assert!(media.status.as_deref().unwrap_or("").contains("paplay"));
        assert!(!media.playback.is_playing());

        // aplay is installed but cannot decode FLAC.
        let only_aplay = vec![PlayerBin {
            kind: crate::audio::PlayerKind::Aplay,
            path: PathBuf::from("/usr/bin/aplay"),
        }];
        media
            .entries
            .push(audio_entry("rec.flac", None, Some(3.0)));
        let error = media
            .play_audio_with(1, &only_aplay, &PanicSpawner, now)
            .unwrap_err();
        assert!(error.contains("FLAC"), "{error}");
        assert!(error.contains("paplay"), "{error}");
    }

    #[test]
    fn audio_is_placed_on_the_track_or_the_map_centre() {
        let gpx = rosm_core::gpx::parse(
            r#"<gpx><trk><trkseg>
              <trkpt lat="0" lon="0"><time>2026-12-07T10:00:00Z</time></trkpt>
              <trkpt lat="0.002" lon="0.002"><time>2026-12-07T10:00:10Z</time></trkpt>
            </trkseg></trk></gpx>"#,
        );
        let mut media = Media::default();
        media.entries.push(audio_entry(
            "rec.wav",
            rosm_core::gpx::parse_time("2026-12-07T10:00:05Z"),
            Some(5.0),
        ));
        assert_eq!(media.place_entries(None, (52.0, 8.0)), 1);
        assert_eq!(media.entries[0].position, Some((52.0, 8.0)));
        // Correlating later replaces the centre fallback with the track point.
        assert_eq!(media.place_entries(Some(&gpx), (52.0, 8.0)), 1);
        let (lat, lon) = media.entries[0].position.unwrap();
        assert!((lat - 0.001).abs() < 1e-9);
        assert!((lon - 0.001).abs() < 1e-9);
        assert!(media.entries[0].track_position.is_some());
    }

    #[test]
    fn the_play_head_follows_the_track_by_position_and_sync_offset() {
        let gpx = rosm_core::gpx::parse(
            r#"<gpx><trk><trkseg>
              <trkpt lat="0" lon="0"><time>2026-12-07T10:00:00Z</time></trkpt>
              <trkpt lat="0.002" lon="0.002"><time>2026-12-07T10:00:10Z</time></trkpt>
            </trkseg></trk></gpx>"#,
        );
        let now = Instant::now();
        let mut media = Media::default();
        media.entries.push(audio_entry(
            "rec.wav",
            rosm_core::gpx::parse_time("2026-12-07T10:00:05Z"),
            Some(10.0),
        ));
        media.correlate(&gpx);
        // The exact track point at the recording start.
        media.preview_audio_position(0, 0.0, now);
        assert_eq!(media.playhead_position(Some(&gpx), now), Some((0.001, 0.001)));
        // Interpolated five seconds later.
        media.preview_audio_position(0, 5.0, now);
        let (lat, lon) = media.playhead_position(Some(&gpx), now).unwrap();
        assert!((lat - 0.002).abs() < 1e-9, "{lat}");
        assert!((lon - 0.002).abs() < 1e-9, "{lon}");
        // A sync offset shifts the play head against the track.
        media.set_sync_offset(0, -4.0);
        let (lat, _) = media.playhead_position(Some(&gpx), now).unwrap();
        assert!((lat - 0.0012).abs() < 1e-9, "{lat}");
        // Without a track there is no play head.
        assert_eq!(media.playhead_position(None, now), None);
    }

    /// A GPX track that walks 0.001° north per second for ten seconds.
    fn ten_second_gpx() -> rosm_core::gpx::Gpx {
        rosm_core::gpx::parse(
            r#"<gpx><trk><trkseg>
              <trkpt lat="0" lon="0"><time>2026-12-07T10:00:00Z</time></trkpt>
              <trkpt lat="0.01" lon="0.01"><time>2026-12-07T10:00:10Z</time></trkpt>
            </trkseg></trk></gpx>"#,
        )
    }

    #[test]
    fn nearest_track_time_projects_onto_the_polyline() {
        let points = timed_points(&ten_second_gpx());
        // Halfway along the segment: five seconds after the first point.
        let middle = nearest_track_time(&points, 0.005, 0.005).unwrap();
        assert!((middle - (points[0].time + 5)).abs() <= 1, "{middle}");
        // Monotonic along the track.
        let mut previous = i64::MIN;
        for step in 0..=10 {
            let fraction = step as f64 / 10.0;
            let time =
                nearest_track_time(&points, 0.01 * fraction, 0.01 * fraction).unwrap();
            assert!(time >= previous, "{time} < {previous}");
            previous = time;
        }
        // A click far from the track still maps to the nearest track point.
        let near_start = nearest_track_time(&points, -5.0, -5.0).unwrap();
        assert_eq!(near_start, points[0].time);
        let near_end = nearest_track_time(&points, 5.0, 5.0).unwrap();
        assert_eq!(near_end, points[1].time);
        // One point is its own nearest point; an empty track has none.
        assert_eq!(nearest_track_time(&points[..1], 1.0, 1.0), Some(points[0].time));
        assert_eq!(nearest_track_time(&[], 0.0, 0.0), None);
    }

    #[test]
    fn playhead_offset_inverts_the_marker_mapping_and_clamps() {
        // The marker maps track_time = entry_time + position + sync_offset.
        let entry_time = 1_000;
        assert_eq!(playhead_offset(entry_time, 0.0, 1_005, None), 5.0);
        assert_eq!(playhead_offset(entry_time, 2.0, 1_005, None), 3.0);
        // Clamped to [0, duration].
        assert_eq!(playhead_offset(entry_time, 0.0, 900, None), 0.0);
        assert_eq!(playhead_offset(entry_time, 0.0, 1_030, Some(10.0)), 10.0);
    }

    #[test]
    fn a_map_click_seeks_the_selected_audio_entry() {
        let gpx = ten_second_gpx();
        let now = Instant::now();
        let mut media = Media::default();
        media.entries.push(audio_entry(
            "rec.wav",
            rosm_core::gpx::parse_time("2026-12-07T10:00:00Z"),
            Some(10.0),
        ));
        media.correlate(&gpx);
        media.select_audio(0);
        // A click halfway along the track seeks to five seconds.
        let seconds = media
            .seek_to_map_position(Some(&gpx), 0.005, 0.005, now)
            .expect("the click maps onto the track");
        assert!((seconds - 5.0).abs() < 0.2, "{seconds}");
        assert_eq!(media.playing, Some(0));
        let (lat, _) = media.playhead_position(Some(&gpx), now).unwrap();
        assert!((lat - 0.005).abs() < 1e-6, "{lat}");
        // A far click still seeks to the nearest track point.
        let seconds = media
            .seek_to_map_position(Some(&gpx), 10.0, 10.0, now)
            .expect("far clicks still map");
        assert_eq!(seconds, 10.0);
        // Without a GPX the play head stays where it was: no seek.
        assert_eq!(media.seek_to_map_position(None, 0.0, 0.0, now), None);
        assert_eq!(media.position_at(now), 10.0);
        // Without an audio entry there is nothing to move either.
        let mut empty = Media::default();
        assert_eq!(
            empty.seek_to_map_position(Some(&gpx), 0.005, 0.005, now),
            None
        );
    }

    #[test]
    fn the_play_head_drag_captures_and_restores_the_position() {
        let now = Instant::now();
        let mut media = Media::default();
        media.entries.push(audio_entry("rec.wav", None, Some(10.0)));
        media.preview_audio_position(0, 2.0, now);
        let mut drag = PlayHeadDrag::default();
        assert!(drag.begin(&media, now));
        assert!(drag.is_active());
        media.seek_audio(7.0, now);
        assert_eq!(media.position_at(now), 7.0);
        assert!(drag.cancel(&mut media, now));
        assert_eq!(media.position_at(now), 2.0);
        assert!(!drag.is_active());
        // Nothing to restore after the gesture was committed.
        assert!(!drag.cancel(&mut media, now));
        // No audio entry: the gesture does not start.
        let mut empty = Media::default();
        assert!(!PlayHeadDrag::default().begin(&empty, now));
        empty.entries.push(audio_entry("rec.wav", None, None));
        empty.select_audio(0);
        let mut drag = PlayHeadDrag::default();
        assert!(drag.begin(&empty, now));
        drag.finish();
        assert!(!drag.is_active());
    }

    /// A spawner for clock tests: no process, the child never exits.
    struct IdleSpawner;

    impl Spawner for IdleSpawner {
        fn spawn(
            &self,
            _player: &PlayerBin,
            _path: &Path,
            _start: f64,
        ) -> Result<Box<dyn crate::audio::ChildProcess>, String> {
            struct Idle;
            impl crate::audio::ChildProcess for Idle {
                fn kill(&mut self) -> std::io::Result<()> {
                    Ok(())
                }
                fn try_wait(&mut self) -> std::io::Result<Option<i32>> {
                    Ok(None)
                }
            }
            Ok(Box::new(Idle))
        }
    }

    fn aplay() -> PlayerBin {
        PlayerBin {
            kind: crate::audio::PlayerKind::Aplay,
            path: PathBuf::from("/usr/bin/aplay"),
        }
    }

    #[test]
    fn the_preferred_player_wins_and_falls_back_for_its_format() {
        use crate::audio::PlayerKind;
        let now = Instant::now();
        let both = [
            PlayerBin {
                kind: PlayerKind::Paplay,
                path: PathBuf::from("/usr/bin/paplay"),
            },
            PlayerBin {
                kind: PlayerKind::Aplay,
                path: PathBuf::from("/usr/bin/aplay"),
            },
        ];
        let mut media = Media::default();
        media.preferred_player = Some("aplay".to_owned());
        media.entries.push(audio_entry("rec.wav", None, Some(2.0)));
        media
            .play_audio_with(0, &both, &IdleSpawner, now)
            .unwrap();
        assert_eq!(media.playback.player().unwrap().kind, PlayerKind::Aplay);
        // aplay cannot decode FLAC, so the next installed player is used.
        media.entries.push(audio_entry("rec.flac", None, Some(3.0)));
        media
            .play_audio_with(1, &both, &IdleSpawner, now)
            .unwrap();
        assert_eq!(media.playback.player().unwrap().kind, PlayerKind::Paplay);
    }

    #[test]
    fn interpolation_between_points_is_fractional() {
        let points = timed_points(&ten_second_gpx());
        let ((lat, _), _) = interpolate_at(&points, points[0].time as f64 + 2.5).unwrap();
        assert!((lat - 0.0025).abs() < 1e-9, "{lat}");
        // The integer entry point keeps working.
        assert_eq!(
            interpolate(&points, points[0].time).unwrap().0,
            (points[0].lat, points[0].lon)
        );
    }

    #[test]
    fn playback_advances_the_play_head_by_track_time_and_the_offset() {
        let gpx = ten_second_gpx();
        let now = Instant::now();
        let mut media = Media::default();
        media.entries.push(audio_entry(
            "rec.wav",
            rosm_core::gpx::parse_time("2026-12-07T10:00:00Z"),
            Some(10.0),
        ));
        media.correlate(&gpx);
        media
            .play_audio_with(0, &[aplay()], &IdleSpawner, now)
            .unwrap();
        let at = |media: &Media, seconds: f64| {
            media
                .playhead_position(Some(&gpx), now + std::time::Duration::from_secs_f64(seconds))
                .unwrap()
        };
        let start = at(&media, 0.0);
        let half = at(&media, 0.5);
        // The track moves 0.01° over 10 s: 0.5 s of track time is 0.0005°.
        assert!((half.0 - start.0 - 0.0005).abs() < 1e-6, "{start:?} {half:?}");
        // The sync offset shifts the marker by the same track time.
        media.set_sync_offset(0, 2.0);
        let shifted = at(&media, 0.5);
        assert!((shifted.0 - half.0 - 0.002).abs() < 1e-6, "{shifted:?} {half:?}");
        // Pausing freezes the play head where the clock stopped.
        media.pause_audio(now + std::time::Duration::from_secs_f64(0.5));
        let frozen = at(&media, 0.5);
        assert_eq!(frozen, at(&media, 5.0));
        // Stopping rewinds it to the entry position.
        media.set_sync_offset(0, 0.0);
        media.stop_audio();
        assert_eq!(at(&media, 5.0), start);
    }

    #[test]
    fn jumping_between_audio_waypoints_wraps_around() {
        let mut media = Media::default();
        media.entries.push(MediaEntry {
            path: PathBuf::from("photo.jpg"),
            kind: MediaKind::Photo,
            time: None,
            position: None,
            track_position: None,
            offset: None,
            duration: None,
            sync_offset: 0.0,
        });
        media.entries.push(audio_entry("a.wav", None, None));
        media.entries.push(audio_entry("b.flac", None, None));
        assert_eq!(media.audio_indices(), vec![1, 2]);
        assert_eq!(media.next_audio(true), Some(1));
        assert_eq!(media.next_audio(true), Some(2));
        assert_eq!(media.next_audio(true), Some(1));
        assert_eq!(media.next_audio(false), Some(2));
        assert!(media.audio_window);
    }
}
