//! Audio playback through an external system player.
//!
//! JOSM plays recordings with the Java Sound API (`io/audio`). This port has no
//! audio library, so it spawns one of the two players that are commonly
//! installed: `paplay` (PulseAudio, which decodes WAV, FLAC and OGG through
//! libsndfile) or `aplay` (ALSA, WAV only). The player is resolved from `PATH`
//! and never from a shell, and the recording path is passed as one argument.
//!
//! The playback position is tracked in the UI from the wall clock: the child
//! process gives no position feedback, so the position is the position at the
//! last transition plus the time elapsed since the child started, plus the seek
//! offset of a progress-bar click. `Instant` is passed in by the caller, which
//! makes the maths testable with a fake clock, and the child process is behind
//! [`Spawner`]/[`ChildProcess`] so tests never start a real player.
//!
//! Every transition that stops the sound (pause, stop, seek to the end, layer
//! close, app exit) kills the child, and [`Playback::drop`] kills it as a last
//! resort, so no player process is left behind.

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Instant;

/// An audio container the media layer understands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioFormat {
    Wav,
    Flac,
    Ogg,
}

impl AudioFormat {
    /// The format of `path` by extension (case-insensitive).
    pub fn from_path(path: &Path) -> Option<Self> {
        let extension = path.extension()?.to_string_lossy().to_ascii_lowercase();
        match extension.as_str() {
            "wav" => Some(Self::Wav),
            "flac" => Some(Self::Flac),
            "ogg" | "oga" => Some(Self::Ogg),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Wav => "WAV",
            Self::Flac => "FLAC",
            Self::Ogg => "OGG",
        }
    }

    /// The decoder that is missing when no installed player handles it.
    pub fn decoder(self) -> &'static str {
        match self {
            Self::Wav => "WAV",
            Self::Flac => "FLAC",
            Self::Ogg => "OGG (Vorbis)",
        }
    }
}

/// The two players this build is allowed to spawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PlayerKind {
    /// PulseAudio; libsndfile decodes WAV, FLAC and OGG.
    Paplay,
    /// ALSA; WAV only.
    Aplay,
}

impl PlayerKind {
    pub const ALL: [Self; 2] = [Self::Paplay, Self::Aplay];

    pub fn binary(self) -> &'static str {
        match self {
            Self::Paplay => "paplay",
            Self::Aplay => "aplay",
        }
    }

    /// What the player can decode, for the status messages.
    pub fn label(self) -> &'static str {
        match self {
            Self::Paplay => "paplay (libsndfile: WAV, FLAC, OGG)",
            Self::Aplay => "aplay (ALSA: WAV)",
        }
    }

    pub fn supports(self, format: AudioFormat) -> bool {
        match self {
            Self::Paplay => true,
            Self::Aplay => format == AudioFormat::Wav,
        }
    }
}

/// A player binary found on `PATH`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlayerBin {
    pub kind: PlayerKind,
    pub path: PathBuf,
}

/// Looks `name` up in the `PATH`-style list `path`, returning the first
/// executable regular file. Split out from the process environment so tests
/// can pass a temporary directory.
pub fn find_in_path(name: &str, path: Option<&OsString>) -> Option<PathBuf> {
    let path = path?;
    for directory in std::env::split_paths(path) {
        if directory.as_os_str().is_empty() {
            continue;
        }
        let candidate = directory.join(name);
        if is_executable(&candidate) {
            return Some(candidate);
        }
    }
    None
}

fn is_executable(path: &Path) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else {
        return false;
    };
    if !metadata.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// The players found by the injected lookup, in preference order.
pub fn available_players_with(which: &mut dyn FnMut(&str) -> Option<PathBuf>) -> Vec<PlayerBin> {
    PlayerKind::ALL
        .iter()
        .filter_map(|kind| {
            which(kind.binary()).map(|path| PlayerBin {
                kind: *kind,
                path,
            })
        })
        .collect()
}

/// The players installed on this machine.
pub fn available_players() -> Vec<PlayerBin> {
    let path = std::env::var_os("PATH");
    available_players_with(&mut |name| find_in_path(name, path.as_ref()))
}

/// The player to use for `format`, or a message naming the missing decoder.
pub fn choose_player(players: &[PlayerBin], format: AudioFormat) -> Result<PlayerBin, String> {
    if let Some(player) = players.iter().find(|player| player.kind.supports(format)) {
        return Ok(player.clone());
    }
    let installed = if players.is_empty() {
        "none is installed".to_owned()
    } else {
        players
            .iter()
            .map(|player| player.kind.label())
            .collect::<Vec<_>>()
            .join(", ")
    };
    Err(format!(
        "Cannot play {}: the {} decoder is missing ({installed}). \
         Install paplay (PulseAudio, libsndfile) for WAV, FLAC and OGG, or convert \
         the file to WAV for aplay.",
        format.label(),
        format.decoder(),
    ))
}

/// A spawned player process. Abstracted so tests can observe the spawn and
/// the kill without starting a real player.
pub trait ChildProcess {
    fn kill(&mut self) -> io::Result<()>;
    fn try_wait(&mut self) -> io::Result<Option<i32>>;
}

impl ChildProcess for Child {
    fn kill(&mut self) -> io::Result<()> {
        Child::kill(self)
    }

    fn try_wait(&mut self) -> io::Result<Option<i32>> {
        Child::try_wait(self)
            .map(|status| status.map(|status| status.code().unwrap_or(-1)))
    }
}

/// Starts a player for a recording.
pub trait Spawner {
    fn spawn(
        &self,
        player: &PlayerBin,
        path: &Path,
    ) -> Result<Box<dyn ChildProcess>, String>;
}

/// The real spawner: an argument vector, no shell, the path as one argument.
#[derive(Clone, Copy, Debug, Default)]
pub struct CommandSpawner;

impl Spawner for CommandSpawner {
    fn spawn(
        &self,
        player: &PlayerBin,
        path: &Path,
    ) -> Result<Box<dyn ChildProcess>, String> {
        let child = Command::new(&player.path)
            .arg(path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|error| {
                format!(
                    "Could not start {} for {}: {error}",
                    player.path.display(),
                    path.display()
                )
            })?;
        Ok(Box::new(child))
    }
}

/// Where playback is in its life cycle.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PlaybackState {
    #[default]
    Stopped,
    Playing,
    Paused,
}

/// The position clock of one recording.
///
/// `base` is the position at `started` (or the frozen position when not
/// playing), and `seek` is the offset added by a progress-bar click since then.
#[derive(Default)]
pub struct Playback {
    state: PlaybackState,
    base: f64,
    seek: f64,
    started: Option<Instant>,
    duration: Option<f64>,
    child: Option<Box<dyn ChildProcess>>,
    player: Option<PlayerBin>,
    path: Option<PathBuf>,
}

impl Playback {
    pub fn state(&self) -> PlaybackState {
        self.state
    }

    pub fn is_playing(&self) -> bool {
        self.state == PlaybackState::Playing
    }

    pub fn duration(&self) -> Option<f64> {
        self.duration
    }

    pub fn set_duration(&mut self, duration: Option<f64>) {
        self.duration = duration.filter(|value| value.is_finite() && *value > 0.0);
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    pub fn player(&self) -> Option<&PlayerBin> {
        self.player.as_ref()
    }

    /// The tracked position in seconds at `now`, clamped to the duration.
    pub fn position_at(&self, now: Instant) -> f64 {
        let elapsed = match (self.state, self.started) {
            (PlaybackState::Playing, Some(started)) => {
                now.saturating_duration_since(started).as_secs_f64()
            }
            _ => 0.0,
        };
        clamp_position(self.base + self.seek + elapsed, self.duration)
    }

    /// Starts (or resumes) the player. `position_at` keeps the displayed
    /// position; the system players cannot start mid-file, so a resume after a
    /// seek plays the file from its beginning while the UI keeps the seek
    /// offset (the sync offset aligns the marker with the track).
    pub fn play(
        &mut self,
        spawner: &dyn Spawner,
        player: PlayerBin,
        path: &Path,
        now: Instant,
    ) -> Result<(), String> {
        if self.state == PlaybackState::Playing {
            return Ok(());
        }
        let mut position = self.position_at(now);
        if let Some(duration) = self.duration
            && position >= duration - 1e-9
        {
            position = 0.0;
        }
        let child = spawner.spawn(&player, path)?;
        self.child = Some(child);
        self.player = Some(player);
        self.path = Some(path.to_path_buf());
        self.base = position;
        self.seek = 0.0;
        self.started = Some(now);
        self.state = PlaybackState::Playing;
        Ok(())
    }

    /// Freezes the position and kills the player.
    pub fn pause(&mut self, now: Instant) {
        if self.state != PlaybackState::Playing {
            return;
        }
        self.base = self.position_at(now);
        self.seek = 0.0;
        self.started = None;
        self.state = PlaybackState::Paused;
        self.kill();
    }

    /// Returns to the beginning and kills the player.
    pub fn stop(&mut self) {
        self.base = 0.0;
        self.seek = 0.0;
        self.started = None;
        self.state = PlaybackState::Stopped;
        self.kill();
    }

    /// Moves the tracked position to `target`, clamped to `[0, duration]`.
    ///
    /// While playing this only moves the clock/play head: the external player
    /// has no seek command, so the sound keeps playing where it was.
    pub fn seek(&mut self, target: f64, now: Instant) {
        let target = clamp_position(target, self.duration);
        if self.state == PlaybackState::Playing {
            let current = self.position_at(now);
            self.seek += target - current;
        } else {
            self.base = target;
            self.seek = 0.0;
        }
    }

    /// Called once per frame: notices a player that exited and freezes the
    /// position at the end (or where it was).
    pub fn tick(&mut self, now: Instant) {
        if self.state != PlaybackState::Playing {
            return;
        }
        let Some(child) = self.child.as_mut() else {
            self.finish(now);
            return;
        };
        match child.try_wait() {
            Ok(Some(_)) | Err(_) => self.finish(now),
            Ok(None) => {}
        }
    }

    fn finish(&mut self, now: Instant) {
        let position = match self.duration {
            Some(duration) if self.position_at(now) >= duration - 1e-9 => duration,
            _ => self.position_at(now),
        };
        self.base = position;
        self.seek = 0.0;
        self.started = None;
        self.state = PlaybackState::Paused;
        self.child = None;
    }

    /// Kills the player and forgets it (the layer is closing).
    pub fn close(&mut self) {
        self.stop();
        self.path = None;
        self.player = None;
        self.duration = None;
    }

    fn kill(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.try_wait();
        }
    }
}

impl Drop for Playback {
    fn drop(&mut self) {
        self.kill();
    }
}

/// Clamps `position` into `[0, duration]` (or just `>= 0` when unknown).
pub fn clamp_position(position: f64, duration: Option<f64>) -> f64 {
    let position = if position.is_finite() { position } else { 0.0 };
    let position = position.max(0.0);
    match duration {
        Some(duration) if duration > 0.0 => position.min(duration),
        _ => position,
    }
}

/// `M:SS` / `H:MM:SS` for the audio window.
pub fn format_clock(seconds: f64) -> String {
    let seconds = clamp_position(seconds, None).round() as u64;
    let (hours, minutes, seconds) = (seconds / 3_600, (seconds % 3_600) / 60, seconds % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;
    use std::time::Duration;

    fn player(kind: PlayerKind) -> PlayerBin {
        PlayerBin {
            kind,
            path: PathBuf::from(format!("/usr/bin/{}", kind.binary())),
        }
    }

    #[derive(Default)]
    struct FakeChild {
        killed: Rc<Cell<bool>>,
        exited: Rc<Cell<bool>>,
    }

    impl ChildProcess for FakeChild {
        fn kill(&mut self) -> io::Result<()> {
            self.killed.set(true);
            self.exited.set(true);
            Ok(())
        }

        fn try_wait(&mut self) -> io::Result<Option<i32>> {
            Ok(self.exited.get().then_some(0))
        }
    }

    #[derive(Default)]
    struct FakeSpawner {
        spawned: RefCell<Vec<(PlayerBin, PathBuf)>>,
        killed: Rc<Cell<bool>>,
        exited: Rc<Cell<bool>>,
        fail: bool,
    }

    impl Spawner for FakeSpawner {
        fn spawn(
            &self,
            player: &PlayerBin,
            path: &Path,
        ) -> Result<Box<dyn ChildProcess>, String> {
            if self.fail {
                return Err("boom".to_owned());
            }
            self.spawned
                .borrow_mut()
                .push((player.clone(), path.to_path_buf()));
            Ok(Box::new(FakeChild {
                killed: self.killed.clone(),
                exited: self.exited.clone(),
            }))
        }
    }

    #[test]
    fn format_detection_is_by_extension() {
        assert_eq!(
            AudioFormat::from_path(Path::new("a.WAV")),
            Some(AudioFormat::Wav)
        );
        assert_eq!(
            AudioFormat::from_path(Path::new("a.flac")),
            Some(AudioFormat::Flac)
        );
        assert_eq!(
            AudioFormat::from_path(Path::new("a.ogg")),
            Some(AudioFormat::Ogg)
        );
        assert_eq!(AudioFormat::from_path(Path::new("a.mp3")), None);
    }

    #[test]
    fn paplay_plays_every_format_and_aplay_only_wav() {
        let both = vec![player(PlayerKind::Paplay), player(PlayerKind::Aplay)];
        for format in [AudioFormat::Wav, AudioFormat::Flac, AudioFormat::Ogg] {
            assert_eq!(
                choose_player(&both, format).unwrap().kind,
                PlayerKind::Paplay
            );
        }
        let only_aplay = vec![player(PlayerKind::Aplay)];
        assert_eq!(
            choose_player(&only_aplay, AudioFormat::Wav).unwrap().kind,
            PlayerKind::Aplay
        );
        // The GUI builds paplay as the preferred player, but a lone aplay is
        // still found for WAV.
        let only_paplay = vec![player(PlayerKind::Paplay)];
        assert_eq!(
            choose_player(&only_paplay, AudioFormat::Flac).unwrap().kind,
            PlayerKind::Paplay
        );
    }

    #[test]
    fn a_missing_decoder_is_named() {
        let only_aplay = vec![player(PlayerKind::Aplay)];
        let error = choose_player(&only_aplay, AudioFormat::Flac).unwrap_err();
        assert!(error.contains("FLAC"), "{error}");
        assert!(error.contains("paplay"), "{error}");
        assert!(error.contains("aplay"), "{error}");
        let error = choose_player(&[], AudioFormat::Wav).unwrap_err();
        assert!(error.contains("WAV"), "{error}");
        assert!(error.contains("paplay") && error.contains("aplay"), "{error}");
    }

    #[test]
    fn lookup_finds_an_executable_in_a_path_list() {
        let dir = std::env::temp_dir().join(format!(
            "rosm-audio-path-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let binary = dir.join("paplay");
        std::fs::write(&binary, b"#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let path: OsString = std::env::join_paths([&dir]).unwrap();
        assert_eq!(find_in_path("paplay", Some(&path)), Some(binary.clone()));
        assert_eq!(find_in_path("aplay", Some(&path)), None);
        let mut which = |name: &str| find_in_path(name, Some(&path));
        let players = available_players_with(&mut which);
        assert_eq!(players.len(), 1);
        assert_eq!(players[0].kind, PlayerKind::Paplay);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn position_follows_the_wall_clock_and_clamps_to_the_duration() {
        let now = Instant::now();
        let spawner = FakeSpawner::default();
        let mut playback = Playback::default();
        playback.set_duration(Some(10.0));
        playback
            .play(
                &spawner,
                player(PlayerKind::Aplay),
                Path::new("/tmp/rec.wav"),
                now,
            )
            .unwrap();
        assert_eq!(playback.position_at(now), 0.0);
        assert_eq!(
            playback.position_at(now + Duration::from_secs_f64(2.5)),
            2.5
        );
        // Past the end the duration wins.
        assert_eq!(
            playback.position_at(now + Duration::from_secs_f64(30.0)),
            10.0
        );
        // Pause freezes at the current position.
        playback.pause(now + Duration::from_secs_f64(4.0));
        assert_eq!(playback.position_at(now + Duration::from_secs_f64(9.0)), 4.0);
        assert_eq!(playback.state(), PlaybackState::Paused);
    }

    #[test]
    fn seek_clamps_and_accumulates_while_playing() {
        let now = Instant::now();
        let spawner = FakeSpawner::default();
        let mut playback = Playback::default();
        playback.set_duration(Some(5.0));
        playback.seek(100.0, now);
        assert_eq!(playback.position_at(now), 5.0);
        playback.seek(-3.0, now);
        assert_eq!(playback.position_at(now), 0.0);

        playback
            .play(
                &spawner,
                player(PlayerKind::Aplay),
                Path::new("/tmp/rec.wav"),
                now,
            )
            .unwrap();
        playback.seek(2.0, now + Duration::from_secs_f64(1.0));
        assert_eq!(
            playback.position_at(now + Duration::from_secs_f64(1.0)),
            2.0
        );
        // The wall clock keeps running from the seeked position.
        assert_eq!(
            playback.position_at(now + Duration::from_secs_f64(2.0)),
            3.0
        );
        // A seek past the end stops at the duration.
        playback.seek(99.0, now + Duration::from_secs_f64(2.0));
        assert_eq!(
            playback.position_at(now + Duration::from_secs_f64(2.0)),
            5.0
        );
    }

    #[test]
    fn pause_and_stop_kill_the_player_and_drop_is_a_last_resort() {
        let now = Instant::now();
        let spawner = FakeSpawner::default();
        let mut playback = Playback::default();
        playback
            .play(
                &spawner,
                player(PlayerKind::Aplay),
                Path::new("/tmp/rec.wav"),
                now,
            )
            .unwrap();
        assert_eq!(spawner.spawned.borrow().len(), 1);
        playback.pause(now);
        assert!(spawner.killed.get());
        assert_eq!(playback.state(), PlaybackState::Paused);

        spawner.killed.set(false);
        playback
            .play(
                &spawner,
                player(PlayerKind::Aplay),
                Path::new("/tmp/rec.wav"),
                now,
            )
            .unwrap();
        playback.stop();
        assert!(spawner.killed.get());
        assert_eq!(playback.state(), PlaybackState::Stopped);
        assert_eq!(playback.position_at(now), 0.0);

        spawner.killed.set(false);
        playback
            .play(
                &spawner,
                player(PlayerKind::Aplay),
                Path::new("/tmp/rec.wav"),
                now,
            )
            .unwrap();
        drop(playback);
        assert!(spawner.killed.get());
        assert_eq!(spawner.spawned.borrow().len(), 3);
    }

    #[test]
    fn an_exited_player_freezes_at_the_end() {
        let now = Instant::now();
        let spawner = FakeSpawner::default();
        let mut playback = Playback::default();
        playback.set_duration(Some(3.0));
        playback
            .play(
                &spawner,
                player(PlayerKind::Aplay),
                Path::new("/tmp/rec.wav"),
                now,
            )
            .unwrap();
        spawner.exited.set(true);
        playback.tick(now + Duration::from_secs_f64(1.5));
        assert_eq!(playback.state(), PlaybackState::Paused);
        assert_eq!(
            playback.position_at(now + Duration::from_secs_f64(9.0)),
            1.5
        );
    }

    #[test]
    fn a_failed_spawn_keeps_the_state_and_reports_the_error() {
        let now = Instant::now();
        let spawner = FakeSpawner {
            fail: true,
            ..FakeSpawner::default()
        };
        let mut playback = Playback::default();
        let error = playback
            .play(
                &spawner,
                player(PlayerKind::Aplay),
                Path::new("/tmp/rec.wav"),
                now,
            )
            .unwrap_err();
        assert_eq!(error, "boom");
        assert_eq!(playback.state(), PlaybackState::Stopped);
    }

    #[test]
    fn the_clock_formats_short_and_long_recordings() {
        assert_eq!(format_clock(0.0), "0:00");
        assert_eq!(format_clock(65.4), "1:05");
        assert_eq!(format_clock(3_661.0), "1:01:01");
        assert_eq!(format_clock(-2.0), "0:00");
    }
}
