//! Frame-time smoothing and adaptive level of detail.
//!
//! The map already has a vertex-budget ladder ([`crate::budget::Detail`]) that
//! reacts to how much is about to be drawn. This module adds the other half:
//! a small controller that watches how fast frames actually come out and
//! simplifies way geometry when the owner's GPU cannot keep up:
//!
//! 1. way paths are simplified with a 2 px Douglas-Peucker tolerance,
//! 2. then with a 4 px tolerance.
//!
//! The ladder never removes ways, labels or node symbols. Earlier ladders
//! dropped labels and short thin ways, which meant a slow debug build or an
//! integrated GPU silently lost every POI name and its footways and service
//! roads a few seconds into a session, and recovery needed ninety fast frames
//! that interactive repaint never produced. Geometry simplification cuts
//! vertices without hiding any primitive or text.
//!
//! Node dots are never part of the ladder either. They are the editing
//! primitives, so a slow GPU must not silently remove them; their size is
//! governed only by the zoom table in [`crate::map::node_dot_radius`].
//!
//! Recovery is deliberately slower and needs a lower frame time than the
//! drop, so a level cannot oscillate on a frame time that sits between the
//! two thresholds. The vertex budget stays the hard cap: this level only
//! simplifies geometry, never allows more vertices.

use std::time::{Duration, Instant};

/// Frames in the moving average the HUD and the controller read.
pub const WINDOW: usize = 30;

/// Longest single frame sample the average keeps. A window left idle for
/// seconds is not slow rendering; clamping keeps one idle gap from looking
/// like thirty slow frames.
pub const MAX_SAMPLE_MS: f32 = 250.0;

/// How much geometry simplification the adaptive controller applies.
///
/// The ladder only ever simplifies way paths: every way, label and node
/// symbol stays drawn whatever the frame time.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Level {
    /// Keep every way point the vertex budget allows.
    #[default]
    Full,
    /// Simplify way geometry with a 2 px tolerance.
    Simplified,
    /// Simplify way geometry with a 4 px tolerance.
    Coarse,
}

impl Level {
    pub fn label(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::Simplified => "simplified",
            Self::Coarse => "coarse",
        }
    }

    /// Douglas-Peucker tolerance in screen points for way geometry.
    pub fn simplify_tolerance(self) -> f32 {
        match self {
            Self::Full => 0.0,
            Self::Simplified => 2.0,
            Self::Coarse => 4.0,
        }
    }

    /// The next level down, or this one at the bottom.
    pub fn down(self) -> Self {
        match self {
            Self::Full => Self::Simplified,
            Self::Simplified => Self::Coarse,
            Self::Coarse => Self::Coarse,
        }
    }

    /// The next level up, or this one at the top.
    pub fn up(self) -> Self {
        match self {
            Self::Full => Self::Full,
            Self::Simplified => Self::Full,
            Self::Coarse => Self::Simplified,
        }
    }
}

/// The thresholds and frame counts of the adaptive policy.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Policy {
    /// Whether the controller runs at all (`Auto`); `false` is `Off`.
    pub enabled: bool,
    /// Smoothed frame time above which a level is dropped.
    pub drop_ms: f32,
    /// Consecutive slow frames before a drop.
    pub drop_frames: u32,
    /// Smoothed frame time below which a level is restored.
    pub recover_ms: f32,
    /// Consecutive fast frames before a restore; longer than `drop_frames`.
    pub recover_frames: u32,
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            enabled: true,
            drop_ms: 33.0,
            drop_frames: 30,
            recover_ms: 20.0,
            recover_frames: 90,
        }
    }
}

impl Policy {
    /// Keeps the thresholds in a sane order: recovery must sit strictly below
    /// the drop threshold (the hysteresis band) and recovery must take at
    /// least as many frames as a drop.
    pub fn sanitized(mut self) -> Self {
        self.drop_ms = if self.drop_ms.is_finite() {
            self.drop_ms.clamp(5.0, 1000.0)
        } else {
            33.0
        };
        self.recover_ms = if self.recover_ms.is_finite() {
            self.recover_ms.clamp(0.0, self.drop_ms - 0.1)
        } else {
            self.drop_ms * 0.6
        };
        self.drop_frames = self.drop_frames.clamp(1, 600);
        self.recover_frames = self.recover_frames.clamp(self.drop_frames, 3600);
        self
    }
}

/// Drops or restores one [`Level`] from a stream of smoothed frame times.
#[derive(Clone, Debug, Default)]
pub struct Controller {
    level: Level,
    high_run: u32,
    low_run: u32,
}

impl Controller {
    pub fn level(&self) -> Level {
        self.level
    }

    /// Puts the ladder back at the top (used when adaptation is switched off).
    pub fn reset(&mut self) {
        self.level = Level::Full;
        self.high_run = 0;
        self.low_run = 0;
    }

    /// Forces a level (diagnostics and scripted screenshots).
    pub fn set_level(&mut self, level: Level) {
        self.level = level;
        self.high_run = 0;
        self.low_run = 0;
    }

    /// Feeds one smoothed frame time in milliseconds; returns whether the
    /// level changed.
    pub fn update(&mut self, frame_ms: f32, policy: &Policy) -> bool {
        if !frame_ms.is_finite() || frame_ms < 0.0 {
            return false;
        }
        if frame_ms > policy.drop_ms {
            self.high_run = self.high_run.saturating_add(1);
            self.low_run = 0;
        } else if frame_ms < policy.recover_ms {
            self.low_run = self.low_run.saturating_add(1);
            self.high_run = 0;
        } else {
            // Inside the hysteresis band: neither direction accumulates.
            self.high_run = 0;
            self.low_run = 0;
        }
        if self.high_run >= policy.drop_frames && self.level != Level::Coarse {
            self.level = self.level.down();
            self.high_run = 0;
            self.low_run = 0;
            return true;
        }
        if self.low_run >= policy.recover_frames && self.level != Level::Full {
            self.level = self.level.up();
            self.high_run = 0;
            self.low_run = 0;
            return true;
        }
        false
    }
}

/// The moving average of the last [`WINDOW`] frame times.
#[derive(Clone, Debug)]
pub struct FrameAverage {
    samples: [f32; WINDOW],
    len: usize,
    next: usize,
    sum: f32,
}

impl Default for FrameAverage {
    fn default() -> Self {
        Self {
            samples: [0.0; WINDOW],
            len: 0,
            next: 0,
            sum: 0.0,
        }
    }
}

impl FrameAverage {
    /// Adds one frame time and returns the new average in milliseconds.
    pub fn push(&mut self, frame_ms: f32) -> f32 {
        if !frame_ms.is_finite() {
            return self.average();
        }
        let sample = frame_ms.clamp(0.0, MAX_SAMPLE_MS);
        if self.len == WINDOW {
            self.sum -= self.samples[self.next];
        } else {
            self.len += 1;
        }
        self.samples[self.next] = sample;
        self.sum += sample;
        self.next = (self.next + 1) % WINDOW;
        self.average()
    }

    pub fn average(&self) -> f32 {
        if self.len == 0 {
            0.0
        } else {
            self.sum.max(0.0) / self.len as f32
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}

/// What the owner can configure, persisted with the rest of the UI state.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Settings {
    /// Draw the frame HUD over the map.
    pub hud: bool,
    /// `true` is `Auto`, `false` is `Off`.
    pub adaptive: bool,
    pub drop_ms: f32,
    pub drop_frames: u32,
    pub recover_ms: f32,
    pub recover_frames: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            hud: false,
            adaptive: true,
            drop_ms: 33.0,
            drop_frames: 30,
            recover_ms: 20.0,
            recover_frames: 90,
        }
    }
}

impl Settings {
    pub fn policy(&self) -> Policy {
        Policy {
            enabled: self.adaptive,
            drop_ms: self.drop_ms,
            drop_frames: self.drop_frames,
            recover_ms: self.recover_ms,
            recover_frames: self.recover_frames,
        }
        .sanitized()
    }

    /// Clamps every field after a load or a Preferences edit.
    pub fn sanitized(self) -> Self {
        let policy = self.policy();
        Self {
            hud: self.hud,
            adaptive: policy.enabled,
            drop_ms: policy.drop_ms,
            drop_frames: policy.drop_frames,
            recover_ms: policy.recover_ms,
            recover_frames: policy.recover_frames,
        }
    }
}

/// The per-frame state behind the HUD and the adaptive level.
#[derive(Clone, Debug, Default)]
pub struct FrameState {
    average: FrameAverage,
    controller: Controller,
    total_ms: f32,
    ui_ms: f32,
    vertices: usize,
    /// Start of the previous frame, for the wall-clock frame time.
    last_frame: Option<Instant>,
}

impl FrameState {
    pub fn level(&self) -> Level {
        self.controller.level()
    }

    pub fn set_level(&mut self, level: Level) {
        self.controller.set_level(level);
    }

    pub fn fps(&self) -> f32 {
        if self.total_ms > 0.0 {
            1000.0 / self.total_ms
        } else {
            0.0
        }
    }

    pub fn has_sample(&self) -> bool {
        !self.average.is_empty()
    }

    /// Feeds one measured frame time through the average and the controller.
    /// Returns whether the level changed.
    pub fn sample(&mut self, frame_ms: f32, policy: &Policy) -> bool {
        let smoothed = self.average.push(frame_ms);
        self.total_ms = smoothed;
        if !policy.enabled {
            self.controller.reset();
            return false;
        }
        self.controller.update(smoothed, policy)
    }

    /// Measures the wall-clock gap since the previous frame and adapts.
    /// Returns whether the level changed.
    pub fn tick(&mut self, now: Instant, policy: &Policy) -> bool {
        let Some(previous) = self.last_frame.replace(now) else {
            return false;
        };
        let frame_ms = now.duration_since(previous).as_secs_f32() * 1000.0;
        self.sample(frame_ms, policy)
    }

    /// Records a frame measured elsewhere (the headless renderer); never
    /// changes the level.
    pub fn record_frame(&mut self, total: Duration, ui: Duration, vertices: usize) {
        let smoothed = self.average.push(total.as_secs_f32() * 1000.0);
        self.total_ms = smoothed;
        self.ui_ms = ui.as_secs_f32() * 1000.0;
        self.vertices = vertices;
    }

    pub fn finish(&mut self, ui: Duration, vertices: usize) {
        self.ui_ms = ui.as_secs_f32() * 1000.0;
        self.vertices = vertices;
    }

    /// The two HUD lines: frame time and fps, then the UI build, vertex count
    /// and adaptive level.
    pub fn hud_lines(&self) -> [String; 2] {
        if !self.has_sample() {
            return [
                "frame –".to_owned(),
                format!("ui – · – vtx · LOD {}", self.level().label()),
            ];
        }
        [
            format!("{:.1} ms · {:.0} fps", self.total_ms, self.fps()),
            format!(
                "ui {:.1} ms · {} vtx · LOD {}",
                self.ui_ms,
                compact_count(self.vertices),
                self.level().label()
            ),
        ]
    }
}

/// `1234` as `1.2k`, `1_234_567` as `1.23M`: short enough for the HUD.
pub fn compact_count(count: usize) -> String {
    if count >= 1_000_000 {
        format!("{:.2}M", count as f64 / 1_000_000.0)
    } else if count >= 10_000 {
        format!("{:.0}k", count as f64 / 1000.0)
    } else if count >= 1000 {
        format!("{:.1}k", count as f64 / 1000.0)
    } else {
        count.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(controller: &mut Controller, policy: &Policy, frames: &[f32]) -> Vec<Level> {
        let mut levels = Vec::new();
        for frame in frames {
            controller.update(*frame, policy);
            levels.push(controller.level());
        }
        levels
    }

    #[test]
    fn sustained_slow_frames_step_down_the_ladder() {
        let policy = Policy::default();
        let mut controller = Controller::default();
        // Just under the drop count: no change yet.
        run(&mut controller, &policy, &[40.0; 29]);
        assert_eq!(controller.level(), Level::Full);
        // The 30th slow frame starts simplifying way geometry.
        assert!(controller.update(40.0, &policy));
        assert_eq!(controller.level(), Level::Simplified);
        assert_eq!(controller.level().simplify_tolerance(), 2.0);
        // Another full run is the bottom: coarse geometry, never hidden
        // ways or labels.
        run(&mut controller, &policy, &[40.0; 30]);
        assert_eq!(controller.level(), Level::Coarse);
        assert_eq!(controller.level().simplify_tolerance(), 4.0);
        run(&mut controller, &policy, &[40.0; 120]);
        assert_eq!(controller.level(), Level::Coarse);
    }

    #[test]
    fn sustained_fast_frames_restore_one_level_at_a_time() {
        let policy = Policy::default();
        let mut controller = Controller::default();
        controller.set_level(Level::Coarse);
        // Recovery needs the longer count.
        run(&mut controller, &policy, &[15.0; 89]);
        assert_eq!(controller.level(), Level::Coarse);
        assert!(controller.update(15.0, &policy));
        assert_eq!(controller.level(), Level::Simplified);
        run(&mut controller, &policy, &[15.0; 90]);
        assert_eq!(controller.level(), Level::Full);
        run(&mut controller, &policy, &[15.0; 300]);
        assert_eq!(controller.level(), Level::Full);
    }

    #[test]
    fn the_hysteresis_band_holds_the_level() {
        let policy = Policy::default();
        let mut controller = Controller::default();
        // 25 ms is below the drop (33) and above the restore (20).
        run(&mut controller, &policy, &[25.0; 300]);
        assert_eq!(controller.level(), Level::Full);
        controller.set_level(Level::Coarse);
        run(&mut controller, &policy, &[25.0; 300]);
        assert_eq!(controller.level(), Level::Coarse);
    }

    #[test]
    fn alternating_frames_cannot_oscillate() {
        let policy = Policy::default();
        let mut controller = Controller::default();
        let mut sequence = Vec::new();
        for _ in 0..400 {
            sequence.push(40.0);
            sequence.push(15.0);
        }
        let levels = run(&mut controller, &policy, &sequence);
        assert!(
            levels
                .windows(2)
                .all(|pair| pair[0] == pair[1]
                    || pair[1] == pair[0].up()
                    || pair[1] == pair[0].down()),
            "a level jumped more than one step"
        );
        // The short slow run never reaches the drop count because the fast
        // frame resets it, and the fast run never reaches the longer restore
        // count because the slow frame resets it.
        assert_eq!(controller.level(), Level::Full);
    }

    #[test]
    fn a_band_frame_resets_both_runs() {
        let policy = Policy::default();
        let mut controller = Controller::default();
        run(&mut controller, &policy, &[40.0; 20]);
        // One frame in the band, then 20 more slow frames: 40 total but the
        // run restarted, so no drop.
        controller.update(25.0, &policy);
        run(&mut controller, &policy, &[40.0; 20]);
        assert_eq!(controller.level(), Level::Full);
        run(&mut controller, &policy, &[40.0; 9]);
        assert_eq!(controller.level(), Level::Full);
        // The 30th consecutive slow frame after the band drops.
        assert!(controller.update(40.0, &policy));
        assert_eq!(controller.level(), Level::Simplified);
    }

    #[test]
    fn disabling_the_policy_returns_to_full() {
        let policy = Policy::default();
        let off = Policy {
            enabled: false,
            ..Policy::default()
        };
        let mut state = FrameState::default();
        state.set_level(Level::Simplified);
        for _ in 0..60 {
            state.sample(40.0, &policy);
        }
        assert_eq!(state.level(), Level::Coarse);
        state.sample(40.0, &off);
        assert_eq!(state.level(), Level::Full);
    }

    #[test]
    fn recovery_threshold_stays_below_the_drop_threshold() {
        let policy = Policy {
            drop_ms: 30.0,
            recover_ms: 40.0,
            drop_frames: 10,
            recover_frames: 5,
            ..Policy::default()
        }
        .sanitized();
        assert!(policy.recover_ms < policy.drop_ms);
        assert!(policy.recover_frames >= policy.drop_frames);
        let bad = Policy {
            drop_ms: f32::NAN,
            recover_ms: f32::INFINITY,
            drop_frames: 0,
            recover_frames: 0,
            ..Policy::default()
        }
        .sanitized();
        assert!(bad.drop_ms.is_finite() && bad.drop_ms > 0.0);
        assert!(bad.recover_ms.is_finite() && bad.recover_ms < bad.drop_ms);
        assert!(bad.drop_frames >= 1);
    }

    #[test]
    fn the_average_covers_the_last_window() {
        let mut average = FrameAverage::default();
        assert!(average.is_empty());
        for _ in 0..WINDOW {
            average.push(10.0);
        }
        assert_eq!(average.average(), 10.0);
        // The oldest sample falls out of the window.
        for _ in 0..WINDOW {
            average.push(20.0);
        }
        assert_eq!(average.average(), 20.0);
        // A non-finite sample is ignored.
        average.push(f32::NAN);
        assert_eq!(average.average(), 20.0);
        // An idle gap is clamped instead of counting as its full length.
        average.push(10_000.0);
        let after_idle = average.average();
        assert!(after_idle <= (20.0 * (WINDOW - 1) as f32 + MAX_SAMPLE_MS) / WINDOW as f32 + 0.01);
    }

    #[test]
    fn the_hud_text_is_compact_and_ascii() {
        let mut state = FrameState::default();
        assert!(state.hud_lines()[0].contains('–'));
        state.record_frame(Duration::from_millis(20), Duration::from_millis(4), 12_345);
        let [frame, detail] = state.hud_lines();
        assert_eq!(frame, "20.0 ms · 50 fps");
        assert_eq!(detail, "ui 4.0 ms · 12k vtx · LOD full");
        // Only the middle dot the status bar already uses, no glyph the
        // bundled font might lack.
        assert!(frame.chars().all(|c| c.is_ascii() || c == '·'));
        assert!(detail.chars().all(|c| c.is_ascii() || c == '·'));
        state.set_level(Level::Simplified);
        assert!(state.hud_lines()[1].ends_with("LOD simplified"));
        state.set_level(Level::Coarse);
        assert!(state.hud_lines()[1].ends_with("LOD coarse"));
    }

    #[test]
    fn counts_read_in_k_and_m() {
        assert_eq!(compact_count(0), "0");
        assert_eq!(compact_count(999), "999");
        assert_eq!(compact_count(1000), "1.0k");
        assert_eq!(compact_count(12_345), "12k");
        assert_eq!(compact_count(999_999), "1000k");
        assert_eq!(compact_count(1_234_567), "1.23M");
    }
}
