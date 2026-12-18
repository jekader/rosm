//! GPX layer depth: track statistics, speed/elevation colouring, the
//! elevation profile and the track edits.
//!
//! The GPX layer keeps its own undo history: editing a track never touches the
//! OSM data undo stack. Everything here is plain data and can be tested
//! without a window; only [`crate::ui::gpx`] draws it.

use egui::Color32;

use rosm_core::gpx::{distance, Gpx, GpxTrack};

use crate::layers::GpxLayer;
use crate::map::GPX_COLOR;

/// Width of a GPX track line in points.
pub const GPX_LINE_WIDTH: f32 = 3.0;

/// Most mesh vertices the GPX lines may add to one frame. A point costs about
/// four vertices, so this is roughly 250k points; longer tracks are decimated
/// instead of blowing the frame vertex budget.
pub const GPX_MESH_VERTEX_BUDGET: usize = 1_000_000;

/// How many GPX edits the layer remembers.
pub const GPX_UNDO_LIMIT: usize = 64;

// ---------------------------------------------------------------------------
// Colour modes
// ---------------------------------------------------------------------------

/// How a GPX layer colours its lines.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GpxColorMode {
    /// One colour for every track (the classic GPX green).
    #[default]
    Single,
    /// Blue (slow) to red (fast).
    Speed,
    /// Blue (low) to red (high).
    Elevation,
    /// Blue (short pause) to red (long gap between points).
    TimeGap,
}

impl GpxColorMode {
    pub const ALL: [Self; 4] = [Self::Single, Self::Speed, Self::Elevation, Self::TimeGap];

    /// The stable id used by scripts and sessions.
    pub fn id(self) -> &'static str {
        match self {
            Self::Single => "single",
            Self::Speed => "speed",
            Self::Elevation => "elevation",
            Self::TimeGap => "time",
        }
    }

    pub fn from_id(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|mode| mode.id() == text.trim())
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Single => "Single colour",
            Self::Speed => "By speed",
            Self::Elevation => "By elevation",
            Self::TimeGap => "By time gap",
        }
    }

    /// Whether the legend and the per-point values apply.
    pub fn is_gradient(self) -> bool {
        self != Self::Single
    }
}

/// The value range a colour mode maps over, for the legend and the gradient.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ValueRange {
    pub min: f64,
    pub max: f64,
}

impl ValueRange {
    pub fn new(min: f64, max: f64) -> Self {
        Self {
            min: min.min(max),
            max: max.max(min),
        }
    }

    /// A value's place in the range, clamped to `0..=1`. A range of one value
    /// maps to the middle of the gradient.
    pub fn normalized(self, value: f64) -> f32 {
        if self.max - self.min <= f64::EPSILON {
            0.5
        } else {
            (((value - self.min) / (self.max - self.min)).clamp(0.0, 1.0)) as f32
        }
    }
}

/// The five gradient stops, from low (blue) to high (red).
const GRADIENT: [(f32, [u8; 3]); 5] = [
    (0.0, [40, 110, 255]),
    (0.25, [40, 220, 220]),
    (0.5, [70, 220, 90]),
    (0.75, [250, 220, 60]),
    (1.0, [240, 70, 50]),
];

/// The gradient colour at `t` in `0..=1`.
pub fn gradient(t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    for pair in GRADIENT.windows(2) {
        let ((low_t, low), (high_t, high)) = (pair[0], pair[1]);
        if t <= high_t {
            let local = if high_t > low_t {
                (t - low_t) / (high_t - low_t)
            } else {
                0.0
            };
            let mix = |a: u8, b: u8| (f32::from(a) + (f32::from(b) - f32::from(a)) * local) as u8;
            return Color32::from_rgb(
                mix(low[0], high[0]),
                mix(low[1], high[1]),
                mix(low[2], high[2]),
            );
        }
    }
    Color32::from_rgb(GRADIENT[4].1[0], GRADIENT[4].1[1], GRADIENT[4].1[2])
}

/// The colour of one point in a mode. `previous` is the point before it in
/// the same segment (speed and time gap are differences).
pub fn point_value(
    mode: GpxColorMode,
    previous: Option<&rosm_core::gpx::GpxPoint>,
    point: &rosm_core::gpx::GpxPoint,
) -> Option<f64> {
    match mode {
        GpxColorMode::Single => None,
        GpxColorMode::Elevation => point.elevation,
        GpxColorMode::Speed => {
            let previous = previous?;
            let seconds = (point.time? - previous.time?) as f64;
            (seconds > 0.0).then(|| distance(previous, point) / seconds)
        }
        GpxColorMode::TimeGap => {
            let previous = previous?;
            let seconds = (point.time? - previous.time?) as f64;
            (seconds >= 0.0).then_some(seconds)
        }
    }
}

/// The value range of a mode over every track of a layer, if it has values.
pub fn value_range(gpx: &Gpx, mode: GpxColorMode) -> Option<ValueRange> {
    if !mode.is_gradient() {
        return None;
    }
    let mut min = f64::INFINITY;
    let mut max = f64::NEG_INFINITY;
    let mut seen = false;
    for track in &gpx.tracks {
        for segment in &track.segments {
            for (index, point) in segment.iter().enumerate() {
                let previous = index.checked_sub(1).map(|i| &segment[i]);
                if let Some(value) = point_value(mode, previous, point) {
                    min = min.min(value);
                    max = max.max(value);
                    seen = true;
                }
            }
        }
    }
    seen.then(|| ValueRange::new(min, max))
}

/// The colour of a value in a mode and range.
pub fn color_for(mode: GpxColorMode, value: Option<f64>, range: Option<ValueRange>) -> Color32 {
    if !mode.is_gradient() {
        return GPX_COLOR;
    }
    match (value, range) {
        (Some(value), Some(range)) => gradient(range.normalized(value)),
        _ => GPX_COLOR,
    }
}

/// A value as the legend and the profile readout write it.
pub fn format_value(mode: GpxColorMode, value: f64) -> String {
    match mode {
        GpxColorMode::Single => String::new(),
        // m/s to km/h.
        GpxColorMode::Speed => format!("{:.1} km/h", value * 3.6),
        GpxColorMode::Elevation => format!("{value:.0} m"),
        GpxColorMode::TimeGap => {
            if value >= 60.0 {
                format!("{:.0} min", value / 60.0)
            } else {
                format!("{value:.0} s")
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Elevation profile
// ---------------------------------------------------------------------------

/// One point of the elevation-over-distance profile.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ProfilePoint {
    /// Distance from the track start, in metres.
    pub distance: f64,
    pub elevation: f64,
    /// Speed at this point, in m/s, when the point has a timestamp.
    pub speed: Option<f64>,
    pub lat: f64,
    pub lon: f64,
}

/// The elevation profile of one track plus its zoom and hover state.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ElevationProfile {
    pub points: Vec<ProfilePoint>,
    pub total_distance: f64,
    pub min_elevation: f64,
    pub max_elevation: f64,
    /// 1 shows the whole track; larger zooms in around [`Self::center`].
    pub zoom: f64,
    /// Distance at the middle of the visible window.
    pub center: f64,
    /// Index into [`Self::points`] of the hovered position.
    pub hovered: Option<usize>,
}

impl ElevationProfile {
    /// Builds the profile of one track. Distances accumulate within each
    /// segment; a segment break adds no distance. Missing elevations carry
    /// the last known value (0 before the first one).
    pub fn from_track(track: &GpxTrack) -> Self {
        let mut profile = Self {
            zoom: 1.0,
            ..Self::default()
        };
        let mut last_elevation = 0.0;
        let mut first = true;
        let mut min = f64::INFINITY;
        let mut max = f64::NEG_INFINITY;
        for segment in &track.segments {
            let mut total = profile.total_distance;
            let mut previous: Option<&rosm_core::gpx::GpxPoint> = None;
            let mut speeds: Vec<Option<f64>> = Vec::with_capacity(segment.len());
            for (index, point) in segment.iter().enumerate() {
                let step = previous.map_or(0.0, |prev| {
                    // A segment break keeps the running distance but adds none.
                    if index == 0 {
                        0.0
                    } else {
                        distance(prev, point)
                    }
                });
                total += step;
                let speed = previous.and_then(|prev| {
                    let seconds = (point.time? - prev.time?) as f64;
                    (seconds > 0.0).then(|| step / seconds)
                });
                speeds.push(speed);
                previous = Some(point);
            }
            let mut running = profile.total_distance;
            for (index, point) in segment.iter().enumerate() {
                if index > 0 {
                    running += distance(&segment[index - 1], point);
                }
                let elevation = point.elevation.unwrap_or(last_elevation);
                last_elevation = elevation;
                min = min.min(elevation);
                max = max.max(elevation);
                let speed = speeds[index].or_else(|| speeds.get(index + 1).copied().flatten());
                profile.points.push(ProfilePoint {
                    distance: running,
                    elevation,
                    speed,
                    lat: point.lat,
                    lon: point.lon,
                });
                first = false;
            }
            profile.total_distance = total;
        }
        if first {
            return Self {
                zoom: 1.0,
                ..Self::default()
            };
        }
        profile.min_elevation = min;
        profile.max_elevation = max;
        profile.center = profile.total_distance / 2.0;
        profile
    }

    /// The visible distance window `(start, end)`.
    pub fn visible_range(&self) -> (f64, f64) {
        if self.total_distance <= 0.0 {
            return (0.0, 0.0);
        }
        let zoom = self.zoom.max(1.0);
        let span = (self.total_distance / zoom).min(self.total_distance);
        let start = (self.center - span / 2.0).clamp(0.0, self.total_distance - span);
        (start, start + span)
    }

    /// The point nearest to `distance`, by binary search on the sorted
    /// distances (the first point wins a tie).
    #[cfg(test)]
    pub fn lookup(&self, distance: f64) -> Option<&ProfilePoint> {
        if self.points.is_empty() {
            return None;
        }
        let index = self
            .points
            .partition_point(|point| point.distance < distance);
        let nearest = match index {
            0 => 0,
            index if index >= self.points.len() => self.points.len() - 1,
            index => {
                if distance - self.points[index - 1].distance
                    <= self.points[index].distance - distance
                {
                    index - 1
                } else {
                    index
                }
            }
        };
        self.points.get(nearest)
    }

    /// Hovers the point nearest to `distance` and returns its index.
    pub fn hover(&mut self, distance: f64) -> Option<usize> {
        let index = self
            .points
            .iter()
            .enumerate()
            .min_by(|a, b| {
                (a.1.distance - distance)
                    .abs()
                    .total_cmp(&(b.1.distance - distance).abs())
            })
            .map(|(index, _)| index)?;
        self.hovered = Some(index);
        Some(index)
    }

    /// The hovered point, for the map marker.
    pub fn hovered_point(&self) -> Option<ProfilePoint> {
        self.hovered.and_then(|index| self.points.get(index)).copied()
    }

    /// The distance at a fraction `0..=1` of the visible window.
    #[cfg(test)]
    pub fn distance_at_fraction(&self, fraction: f32) -> f64 {
        let (start, end) = self.visible_range();
        start + (end - start) * f64::from(fraction.clamp(0.0, 1.0))
    }

    /// Zooms by `factor` around `distance`, keeping that distance at the same
    /// place in the window.
    pub fn zoom_at(&mut self, distance: f64, factor: f64) {
        if !(factor > 0.0) || self.total_distance <= 0.0 {
            return;
        }
        let (start, end) = self.visible_range();
        let span = end - start;
        let fraction = if span > 0.0 {
            ((distance - start) / span).clamp(0.0, 1.0)
        } else {
            0.5
        };
        self.zoom = (self.zoom * factor).clamp(1.0, 1000.0);
        let new_span = self.total_distance / self.zoom;
        let new_start = distance - fraction * new_span;
        self.center = new_start + new_span / 2.0;
        let (start, end) = self.visible_range();
        self.center = (start + end) / 2.0;
    }
}

// ---------------------------------------------------------------------------
// Track edits (with the layer's own undo)
// ---------------------------------------------------------------------------

impl GpxLayer {
    fn checkpoint(&mut self) {
        self.undo.push(self.gpx.clone());
        if self.undo.len() > GPX_UNDO_LIMIT {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    /// Rebuilds the profile from the selected track.
    pub fn refresh_profile(&mut self) {
        self.profile = self
            .gpx
            .tracks
            .get(self.selected_track)
            .map(ElevationProfile::from_track)
            .unwrap_or_default();
    }

    /// Selects a track (clamped) and rebuilds its profile.
    pub fn select_track(&mut self, track: usize) {
        if self.gpx.tracks.is_empty() {
            self.selected_track = 0;
        } else {
            self.selected_track = track.min(self.gpx.tracks.len() - 1);
        }
        self.refresh_profile();
    }

    /// Undoes the last GPX edit; returns whether one was undone.
    pub fn undo_edit(&mut self) -> bool {
        let Some(previous) = self.undo.pop() else {
            return false;
        };
        self.redo.push(std::mem::replace(&mut self.gpx, previous));
        self.select_track(self.selected_track);
        true
    }

    /// Redoes the last undone GPX edit.
    pub fn redo_edit(&mut self) -> bool {
        let Some(next) = self.redo.pop() else {
            return false;
        };
        self.undo.push(std::mem::replace(&mut self.gpx, next));
        self.select_track(self.selected_track);
        true
    }

    /// Splits track `track` at `point` of `segment`; the second half becomes a
    /// new track right after it. Returns whether the split happened.
    pub fn split_track(&mut self, track: usize, segment: usize, point: usize) -> bool {
        let Some(source) = self.gpx.tracks.get_mut(track) else {
            return false;
        };
        // `split_at` needs the tail; probe on a clone so nothing changes when
        // the point is out of range.
        let mut probe = source.clone();
        if probe.split_at(segment, point).is_none() {
            return false;
        }
        self.checkpoint();
        let Some(tail) = self.gpx.tracks[track].split_at(segment, point) else {
            return false;
        };
        self.gpx.tracks.insert(track + 1, tail);
        self.select_track(track + 1);
        true
    }

    /// Merges track `second` into track `first`; the second is removed.
    pub fn merge_tracks(&mut self, first: usize, second: usize) -> bool {
        if first == second
            || first >= self.gpx.tracks.len()
            || second >= self.gpx.tracks.len()
        {
            return false;
        }
        self.checkpoint();
        let (target, source) = if second < first {
            (first - 1, second)
        } else {
            (first, second)
        };
        let other = self.gpx.tracks.remove(source);
        self.gpx.tracks[target].merge(other);
        self.select_track(target);
        true
    }

    /// Reverses one track.
    pub fn reverse_track(&mut self, track: usize) -> bool {
        if self.gpx.tracks.get(track).is_none() {
            return false;
        }
        self.checkpoint();
        self.gpx.tracks[track].reverse();
        self.select_track(track);
        true
    }

    /// Deletes one track.
    pub fn delete_track(&mut self, track: usize) -> bool {
        if track >= self.gpx.tracks.len() {
            return false;
        }
        self.checkpoint();
        self.gpx.tracks.remove(track);
        let selected = self.selected_track.min(self.gpx.tracks.len().saturating_sub(1));
        self.select_track(selected);
        true
    }

    /// Deletes `range` from one segment of one track.
    pub fn delete_points(
        &mut self,
        track: usize,
        segment: usize,
        range: std::ops::Range<usize>,
    ) -> usize {
        if self.gpx.tracks.get(track).is_none() {
            return 0;
        }
        let removed = {
            let mut probe = self.gpx.tracks[track].clone();
            probe.delete_points(segment, range.clone())
        };
        if removed == 0 {
            return 0;
        }
        self.checkpoint();
        self.gpx.tracks[track].delete_points(segment, range);
        self.select_track(track);
        removed
    }

    /// Thins one track to points at least `min_distance` metres apart.
    pub fn thin_track(&mut self, track: usize, min_distance: f64) -> usize {
        if self.gpx.tracks.get(track).is_none() || !(min_distance > 0.0) {
            return 0;
        }
        let removed = {
            let mut probe = self.gpx.tracks[track].clone();
            probe.thin(min_distance)
        };
        if removed == 0 {
            return 0;
        }
        self.checkpoint();
        self.gpx.tracks[track].thin(min_distance);
        self.select_track(track);
        removed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rosm_core::gpx::{GpxPoint, GpxTrack};

    fn point(lat: f64, lon: f64, elevation: Option<f64>, time: Option<i64>) -> GpxPoint {
        GpxPoint {
            lat,
            lon,
            elevation,
            time,
        }
    }

    fn track(points: Vec<GpxPoint>) -> GpxTrack {
        GpxTrack {
            name: Some("track".to_owned()),
            desc: None,
            tags: Vec::new(),
            segments: vec![points],
        }
    }

    #[test]
    fn the_gradient_runs_from_blue_to_red() {
        let low = gradient(0.0);
        let high = gradient(1.0);
        assert_eq!(low, Color32::from_rgb(40, 110, 255));
        assert_eq!(high, Color32::from_rgb(240, 70, 50));
        // Middle stops are exact and the ends clamp.
        assert_eq!(gradient(0.5), Color32::from_rgb(70, 220, 90));
        assert_eq!(gradient(-1.0), low);
        assert_eq!(gradient(2.0), high);
        // Red rises with t and blue falls.
        assert!(gradient(0.75).r() > gradient(0.25).r());
    }

    #[test]
    fn colour_ranges_cover_speed_elevation_and_gaps() {
        let gpx = Gpx {
            tracks: vec![track(vec![
                point(0.0, 0.0, Some(100.0), Some(0)),
                point(0.0, 0.001, Some(120.0), Some(10)),
                point(0.0, 0.002, Some(110.0), Some(30)),
            ])],
            ..Gpx::default()
        };
        let elevation = value_range(&gpx, GpxColorMode::Elevation).unwrap();
        assert_eq!((elevation.min, elevation.max), (100.0, 120.0));
        let speed = value_range(&gpx, GpxColorMode::Speed).unwrap();
        assert!((speed.min - 5.559).abs() < 0.1);
        assert!((speed.max - 11.119).abs() < 0.1);
        let gap = value_range(&gpx, GpxColorMode::TimeGap).unwrap();
        assert_eq!((gap.min, gap.max), (10.0, 20.0));
        // Single colour has no range, and a point without a value stays green.
        assert_eq!(value_range(&gpx, GpxColorMode::Single), None);
        assert_eq!(color_for(GpxColorMode::Single, Some(1.0), None), GPX_COLOR);
        assert_eq!(color_for(GpxColorMode::Speed, None, Some(speed)), GPX_COLOR);
        // A value in the range maps to the matching gradient stop.
        assert_eq!(
            color_for(GpxColorMode::Elevation, Some(120.0), Some(elevation)),
            gradient(1.0)
        );
        assert_eq!(
            color_for(GpxColorMode::Elevation, Some(100.0), Some(elevation)),
            gradient(0.0)
        );
        // Equal bounds map to the middle instead of dividing by zero.
        let flat = ValueRange::new(5.0, 5.0);
        assert_eq!(flat.normalized(5.0), 0.5);
    }

    #[test]
    fn values_format_per_mode() {
        assert_eq!(format_value(GpxColorMode::Speed, 10.0), "36.0 km/h");
        assert_eq!(format_value(GpxColorMode::Elevation, 123.4), "123 m");
        assert_eq!(format_value(GpxColorMode::TimeGap, 45.0), "45 s");
        assert_eq!(format_value(GpxColorMode::TimeGap, 120.0), "2 min");
    }

    fn profile_track() -> GpxTrack {
        track(vec![
            point(0.0, 0.0, Some(100.0), Some(0)),
            point(0.0, 0.001, Some(140.0), Some(10)),
            point(0.0, 0.002, Some(120.0), Some(20)),
            point(0.0, 0.003, Some(160.0), Some(30)),
        ])
    }

    #[test]
    fn the_profile_accumulates_distance_and_keeps_speeds() {
        let profile = ElevationProfile::from_track(&profile_track());
        assert_eq!(profile.points.len(), 4);
        // 0.001 degrees on the equator is about 111.2 m per step.
        assert!((profile.points[1].distance - 111.19).abs() < 0.5);
        assert!((profile.total_distance - 3.0 * 111.19).abs() < 1.0);
        assert_eq!(profile.min_elevation, 100.0);
        assert_eq!(profile.max_elevation, 160.0);
        assert!((profile.points[1].speed.unwrap() - 11.119).abs() < 0.1);
        assert_eq!(profile.points[0].speed, profile.points[1].speed);
        assert_eq!(profile.points[1].lat, 0.0);
        assert_eq!(profile.points[1].lon, 0.001);
    }

    #[test]
    fn the_profile_hover_lookup_finds_the_nearest_point() {
        let mut profile = ElevationProfile::from_track(&profile_track());
        assert_eq!(profile.lookup(0.0).unwrap().elevation, 100.0);
        let middle = profile.points[1].distance + 10.0;
        assert_eq!(profile.lookup(middle).unwrap().elevation, 140.0);
        // Past the end clamps to the last point.
        assert_eq!(profile.lookup(1e9).unwrap().elevation, 160.0);
        assert_eq!(profile.lookup(-10.0).unwrap().elevation, 100.0);
        assert_eq!(profile.hover(middle), Some(1));
        assert_eq!(profile.hovered_point().unwrap().lon, 0.001);
        // An empty profile has nothing to hover.
        let mut empty = ElevationProfile::default();
        assert_eq!(empty.hover(10.0), None);
        assert_eq!(empty.lookup(10.0), None);
    }

    #[test]
    fn profile_zoom_keeps_the_cursor_distance_in_place() {
        let mut profile = ElevationProfile::from_track(&profile_track());
        let cursor = profile.points[2].distance;
        let (start, end) = profile.visible_range();
        let fraction = (cursor - start) / (end - start);
        profile.zoom_at(cursor, 4.0);
        assert_eq!(profile.zoom, 4.0);
        let (start, end) = profile.visible_range();
        let after = (cursor - start) / (end - start);
        assert!((fraction - after).abs() < 1e-6, "{fraction} != {after}");
        // Zoom never goes below the whole track and is clamped.
        profile.zoom_at(cursor, 0.0001);
        assert_eq!(profile.zoom, 1.0);
        profile.zoom_at(cursor, 1e9);
        assert_eq!(profile.zoom, 1000.0);
        assert_eq!(profile.distance_at_fraction(0.0), profile.visible_range().0);
    }

    #[test]
    fn the_two_track_fixture_parses_with_elevation_time_and_stats() {
        let gpx = rosm_core::gpx::parse(include_str!("../fixtures/gpx-depth.gpx"));
        assert_eq!(gpx.tracks.len(), 2);
        assert_eq!(gpx.tracks[0].name.as_deref(), Some("Morning loop"));
        assert_eq!(gpx.tracks[1].name.as_deref(), Some("Evening ride"));
        assert_eq!(gpx.tracks[0].point_count(), 12);
        assert_eq!(gpx.tracks[1].point_count(), 7);
        assert_eq!(gpx.tracks[1].segments.len(), 2);
        assert_eq!(gpx.tracks[0].segments[0][0].elevation, Some(420.0));
        let stats = gpx.tracks[0].stats();
        assert!(stats.length > 500.0, "{} m", stats.length);
        assert_eq!(stats.duration, Some(13 * 60));
        assert_eq!(stats.moving_time, 13 * 60);
        assert_eq!(stats.min_elevation, Some(420.0));
        assert_eq!(stats.max_elevation, Some(490.0));
        assert!(stats.elevation_gain > 0.0 && stats.elevation_loss > 0.0);
        assert!(stats.max_speed.unwrap() >= stats.avg_speed.unwrap());
        // Both colour ranges exist for the layer.
        assert!(value_range(&gpx, GpxColorMode::Speed).is_some());
        assert!(value_range(&gpx, GpxColorMode::Elevation).is_some());
        assert!(value_range(&gpx, GpxColorMode::TimeGap).is_some());
    }

    #[test]
    fn layer_edits_have_their_own_undo_history() {
        let gpx = Gpx {
            tracks: vec![
                track(vec![
                    point(0.0, 0.0, Some(10.0), Some(0)),
                    point(0.0, 0.001, Some(20.0), Some(10)),
                    point(0.0, 0.002, Some(15.0), Some(20)),
                ]),
                track(vec![
                    point(0.0, 0.010, Some(30.0), Some(30)),
                    point(0.0, 0.011, Some(35.0), Some(40)),
                ]),
            ],
            ..Gpx::default()
        };
        let mut layer = GpxLayer::from_gpx("tracks", gpx);
        assert_eq!(layer.gpx.tracks.len(), 2);

        assert!(layer.split_track(0, 0, 1));
        assert_eq!(layer.gpx.tracks.len(), 3);
        assert_eq!(layer.selected_track, 1);
        assert!(layer.undo_edit());
        assert_eq!(layer.gpx.tracks.len(), 2);
        assert!(layer.redo_edit());
        assert_eq!(layer.gpx.tracks.len(), 3);
        assert!(layer.undo_edit());

        assert!(layer.reverse_track(0));
        assert_eq!(layer.gpx.tracks[0].segments[0][0].lon, 0.002);
        assert!(layer.merge_tracks(0, 1));
        assert_eq!(layer.gpx.tracks.len(), 1);
        assert_eq!(layer.gpx.tracks[0].segments.len(), 2);

        assert_eq!(layer.delete_points(0, 0, 0..1), 1);
        assert!(layer.delete_track(0));
        assert!(layer.gpx.tracks.is_empty());
        // Every step is one undo entry.
        assert!(layer.undo_edit());
        assert_eq!(layer.gpx.tracks.len(), 1);
        assert!(layer.undo_edit());
        assert!(layer.undo_edit());
        assert!(layer.undo_edit());
        assert_eq!(layer.gpx.tracks.len(), 2);
        assert!(!layer.undo_edit(), "the history is exhausted");
    }

    #[test]
    fn thinning_the_selected_track_updates_the_profile() {
        let gpx = Gpx {
            tracks: vec![track(vec![
                point(0.0, 0.0, Some(10.0), Some(0)),
                point(0.0, 0.001, Some(20.0), Some(10)),
                point(0.0, 0.002, Some(15.0), Some(20)),
            ])],
            ..Gpx::default()
        };
        let mut layer = GpxLayer::from_gpx("thin", gpx);
        assert_eq!(layer.profile.points.len(), 3);
        assert_eq!(layer.thin_track(0, 150.0), 1);
        assert_eq!(layer.profile.points.len(), 2);
        assert_eq!(layer.profile.max_elevation, 15.0);
    }
}
