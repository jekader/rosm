//! GPX import: tracks, routes and waypoints from a GPX file.
//!
//! GPX is XML, so this reuses the flat scanner from [`crate::xml`]. Points keep
//! their coordinates, elevation and time; tracks derive their statistics
//! (length, duration, moving time, speed, elevation gain/loss) and can be
//! edited (split, merged, reversed, thinned) without touching the OSM data.

use std::io;
use std::path::Path;

use crate::xml;

/// One point of a track or route.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GpxPoint {
    pub lat: f64,
    pub lon: f64,
    /// Metres above sea level, from the point's `<ele>` element.
    pub elevation: Option<f64>,
    /// Seconds since the Unix epoch, from the point's `<time>` element.
    pub time: Option<i64>,
}

/// A named track: one or more segments of points.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GpxTrack {
    pub name: Option<String>,
    pub segments: Vec<Vec<GpxPoint>>,
}

/// Speed below which a timed pair counts as standing still, in m/s (1.8 km/h).
pub const MOVING_SPEED: f64 = 0.5;

/// Derived statistics of one track, as the track list shows them.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GpxTrackStats {
    /// Points over all segments.
    pub points: usize,
    /// Ground length in metres.
    pub length: f64,
    /// Time from the first to the last timestamp, summed over segments.
    pub duration: Option<i64>,
    /// Time spent moving (pairs faster than [`MOVING_SPEED`]), in seconds.
    pub moving_time: i64,
    /// Fastest timed pair, in m/s.
    pub max_speed: Option<f64>,
    /// Length over duration, in m/s.
    pub avg_speed: Option<f64>,
    /// Sum of the positive elevation changes, in metres.
    pub elevation_gain: f64,
    /// Sum of the negative elevation changes, in metres.
    pub elevation_loss: f64,
    pub min_elevation: Option<f64>,
    pub max_elevation: Option<f64>,
}

/// Ground distance between two points in metres (haversine on a sphere).
pub fn distance(a: &GpxPoint, b: &GpxPoint) -> f64 {
    const EARTH_RADIUS: f64 = 6_378_137.0;
    let (lat1, lat2) = (a.lat.to_radians(), b.lat.to_radians());
    let dlat = lat2 - lat1;
    let dlon = (b.lon - a.lon).to_radians();
    let h = (dlat * 0.5).sin().powi(2) + lat1.cos() * lat2.cos() * (dlon * 0.5).sin().powi(2);
    2.0 * EARTH_RADIUS * h.sqrt().asin()
}

impl GpxTrack {
    pub fn point_count(&self) -> usize {
        self.segments.iter().map(Vec::len).sum()
    }

    /// Length, time, speed and elevation statistics over every segment.
    pub fn stats(&self) -> GpxTrackStats {
        let mut stats = GpxTrackStats {
            points: self.point_count(),
            ..GpxTrackStats::default()
        };
        let mut duration = None;
        for segment in &self.segments {
            for point in segment {
                if let Some(elevation) = point.elevation {
                    stats.min_elevation = Some(
                        stats
                            .min_elevation
                            .map_or(elevation, |min| min.min(elevation)),
                    );
                    stats.max_elevation = Some(
                        stats
                            .max_elevation
                            .map_or(elevation, |max| max.max(elevation)),
                    );
                }
            }
            for pair in segment.windows(2) {
                let (a, b) = (&pair[0], &pair[1]);
                let length = distance(a, b);
                stats.length += length;
                if let (Some(from), Some(to)) = (a.time, b.time)
                    && to > from
                {
                    let seconds = (to - from) as f64;
                    duration = Some(duration.unwrap_or(0) + (to - from));
                    let speed = length / seconds;
                    stats.max_speed = Some(stats.max_speed.map_or(speed, |max| max.max(speed)));
                    if speed >= MOVING_SPEED {
                        stats.moving_time += to - from;
                    }
                }
                if let (Some(from), Some(to)) = (a.elevation, b.elevation) {
                    if to > from {
                        stats.elevation_gain += to - from;
                    } else {
                        stats.elevation_loss += from - to;
                    }
                }
            }
        }
        stats.duration = duration;
        stats.avg_speed = duration.filter(|seconds| *seconds > 0).map(|seconds| {
            stats.length / seconds as f64
        });
        stats
    }

    /// Reverses every segment and its points.
    pub fn reverse(&mut self) {
        self.segments.reverse();
        for segment in &mut self.segments {
            segment.reverse();
        }
    }

    /// Appends another track's segments to this one.
    pub fn merge(&mut self, other: GpxTrack) {
        self.segments.extend(other.segments);
        if self.name.is_none() {
            self.name = other.name;
        }
    }

    /// Splits the track at one point: this track keeps the points up to and
    /// including it, the returned track starts at it (so both parts share the
    /// split point) and takes the later segments. Nothing is split when the
    /// point is out of range or the second part would be empty.
    pub fn split_at(&mut self, segment: usize, point: usize) -> Option<GpxTrack> {
        let points = self.segments.get(segment)?;
        if point >= points.len() || point + 1 >= points.len() && segment + 1 >= self.segments.len()
        {
            return None;
        }
        let tail_points = points[point..].to_vec();
        let tail_segments: Vec<Vec<GpxPoint>> = self.segments.split_off(segment + 1);
        let head = self.segments.get_mut(segment)?;
        head.truncate(point + 1);
        let mut tail = GpxTrack {
            name: self.name.as_ref().map(|name| format!("{name} (2)")),
            segments: Vec::new(),
        };
        tail.segments.push(tail_points);
        tail.segments.extend(tail_segments);
        Some(tail)
    }

    /// Removes one segment.
    pub fn remove_segment(&mut self, segment: usize) -> bool {
        if segment < self.segments.len() {
            self.segments.remove(segment);
            true
        } else {
            false
        }
    }

    /// Removes `range` from one segment and drops it when it becomes empty.
    /// Returns how many points were removed.
    pub fn delete_points(
        &mut self,
        segment: usize,
        range: std::ops::Range<usize>,
    ) -> usize {
        let Some(points) = self.segments.get_mut(segment) else {
            return 0;
        };
        let start = range.start.min(points.len());
        let end = range.end.min(points.len());
        if start >= end {
            return 0;
        }
        points.drain(start..end);
        let removed = end - start;
        if points.is_empty() {
            self.segments.remove(segment);
        }
        removed
    }

    /// Removes points closer than `min_distance` metres to the previous kept
    /// point; the first and last point of each segment are always kept.
    /// Returns how many points were removed.
    pub fn thin(&mut self, min_distance: f64) -> usize {
        if !(min_distance > 0.0) {
            return 0;
        }
        let mut removed = 0;
        for segment in &mut self.segments {
            if segment.len() < 3 {
                continue;
            }
            let mut kept: Vec<GpxPoint> = Vec::with_capacity(segment.len());
            kept.push(segment[0]);
            for point in &segment[1..segment.len() - 1] {
                if distance(kept.last().unwrap(), point) >= min_distance {
                    kept.push(*point);
                } else {
                    removed += 1;
                }
            }
            let last = segment[segment.len() - 1];
            if distance(kept.last().unwrap(), &last) > 0.0 {
                kept.push(last);
            }
            *segment = kept;
        }
        removed
    }
}

/// A named route: one sequence of points.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GpxRoute {
    pub name: Option<String>,
    pub points: Vec<GpxPoint>,
}

/// A standalone waypoint, usually with a name.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GpxWaypoint {
    pub lat: f64,
    pub lon: f64,
    pub name: Option<String>,
}

/// Everything imported from one GPX document.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Gpx {
    pub tracks: Vec<GpxTrack>,
    pub routes: Vec<GpxRoute>,
    pub waypoints: Vec<GpxWaypoint>,
}

impl Gpx {
    /// Points of every track segment and route, for counting.
    pub fn point_count(&self) -> usize {
        self.tracks
            .iter()
            .flat_map(|track| &track.segments)
            .map(Vec::len)
            .sum::<usize>()
            + self
                .routes
                .iter()
                .map(|route| route.points.len())
                .sum::<usize>()
            + self.waypoints.len()
    }

    pub fn is_empty(&self) -> bool {
        self.point_count() == 0
    }
}

/// Reads and parses a GPX file.
pub fn read_file(path: &Path) -> io::Result<Gpx> {
    let text = std::fs::read_to_string(path)?;
    Ok(parse(&text))
}

/// Parses a GPX document. Malformed points are skipped; an element soup that
/// has no points gives an empty [`Gpx`].
pub fn parse(text: &str) -> Gpx {
    let mut gpx = Gpx::default();
    let mut scanner = xml::Scanner::new(text);
    let mut stack: Vec<&str> = Vec::new();
    let mut current_track: Option<usize> = None;
    let mut current_route: Option<usize> = None;
    let mut current_waypoint: Option<usize> = None;

    while let Some(element) = scanner.next_element() {
        if element.closing {
            match element.name {
                "trk" => current_track = None,
                "rte" => current_route = None,
                "wpt" => current_waypoint = None,
                _ => {}
            }
            stack.pop();
            continue;
        }
        let parent = stack.last().copied();
        match element.name {
            "trk" => {
                gpx.tracks.push(GpxTrack::default());
                current_track = Some(gpx.tracks.len() - 1);
            }
            "trkseg" => {
                if let Some(track) = current_track
                    && let Some(trk) = gpx.tracks.get_mut(track)
                {
                    trk.segments.push(Vec::new());
                }
            }
            "trkpt" => {
                if let (Some(track), Some(point)) = (current_track, point(&element))
                    && let Some(trk) = gpx.tracks.get_mut(track)
                {
                    if trk.segments.is_empty() {
                        trk.segments.push(Vec::new());
                    }
                    if let Some(segment) = trk.segments.last_mut() {
                        segment.push(point);
                    }
                }
            }
            "rte" => {
                gpx.routes.push(GpxRoute::default());
                current_route = Some(gpx.routes.len() - 1);
            }
            "rtept" => {
                if let (Some(route), Some(point)) = (current_route, point(&element))
                    && let Some(rte) = gpx.routes.get_mut(route)
                {
                    rte.points.push(point);
                }
            }
            "wpt" => {
                if let Some(point) = point(&element) {
                    gpx.waypoints.push(GpxWaypoint {
                        lat: point.lat,
                        lon: point.lon,
                        name: None,
                    });
                    current_waypoint = Some(gpx.waypoints.len() - 1);
                }
            }
            "ele" if !element.self_closing => {
                let elevation: Option<f64> = xml::unescape(scanner.text())
                    .trim()
                    .parse()
                    .ok()
                    .filter(|value: &f64| value.is_finite());
                match parent {
                    Some("trkpt") => {
                        if let Some(track) = current_track
                            && let Some(trk) = gpx.tracks.get_mut(track)
                            && let Some(point) = trk.segments.last_mut().and_then(|s| s.last_mut())
                        {
                            point.elevation = elevation;
                        }
                    }
                    Some("rtept") => {
                        if let Some(route) = current_route
                            && let Some(rte) = gpx.routes.get_mut(route)
                            && let Some(point) = rte.points.last_mut()
                        {
                            point.elevation = elevation;
                        }
                    }
                    _ => {}
                }
            }
            "time" if !element.self_closing => {
                let time = parse_time(xml::unescape(scanner.text()).trim());
                match parent {
                    Some("trkpt") => {
                        if let Some(track) = current_track
                            && let Some(trk) = gpx.tracks.get_mut(track)
                            && let Some(point) = trk.segments.last_mut().and_then(|s| s.last_mut())
                        {
                            point.time = time;
                        }
                    }
                    Some("rtept") => {
                        if let Some(route) = current_route
                            && let Some(rte) = gpx.routes.get_mut(route)
                            && let Some(point) = rte.points.last_mut()
                        {
                            point.time = time;
                        }
                    }
                    _ => {}
                }
            }
            "name" if !element.self_closing => {
                let name = xml::unescape(scanner.text()).trim().to_owned();
                if name.is_empty() {
                    continue;
                }
                match parent {
                    Some("trk") => {
                        if let Some(track) = current_track
                            && let Some(trk) = gpx.tracks.get_mut(track)
                        {
                            trk.name = Some(name);
                        }
                    }
                    Some("rte") => {
                        if let Some(route) = current_route
                            && let Some(rte) = gpx.routes.get_mut(route)
                        {
                            rte.name = Some(name);
                        }
                    }
                    Some("wpt") => {
                        if let Some(waypoint) = current_waypoint
                            && let Some(wpt) = gpx.waypoints.get_mut(waypoint)
                        {
                            wpt.name = Some(name);
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        if !element.self_closing {
            stack.push(element.name);
        }
    }
    gpx
}

fn point(element: &xml::Element<'_>) -> Option<GpxPoint> {
    let coordinate = |name: &str, limit: f64| -> Option<f64> {
        let value: f64 = element.attr(name)?.parse().ok()?;
        (value.is_finite() && (-limit..=limit).contains(&value)).then_some(value)
    };
    Some(GpxPoint {
        lat: coordinate("lat", 90.0)?,
        lon: coordinate("lon", 180.0)?,
        elevation: None,
        time: None,
    })
}

/// Days since 1970-01-01 for a proleptic Gregorian date (Howard Hinnant's
/// `days_from_civil`).
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let year_of_era = year - era * 400;
    let month_prime = (i64::from(month) + 9) % 12;
    let day_of_year = (153 * month_prime + 2) / 5 + i64::from(day) - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// Parses an ISO 8601 timestamp (`YYYY-MM-DDTHH:MM:SS`, optional fraction and
/// `Z`/`±HH:MM` zone) into seconds since the Unix epoch. A timestamp without a
/// zone is taken as UTC, like GPX's own convention.
pub fn parse_time(text: &str) -> Option<i64> {
    let bytes = text.as_bytes();
    if bytes.len() < 19 {
        return None;
    }
    let number = |range: std::ops::Range<usize>| -> Option<i64> { text.get(range)?.parse().ok() };
    if bytes[4] != b'-' || bytes[7] != b'-' || bytes[13] != b':' || bytes[16] != b':' {
        return None;
    }
    if bytes[10] != b'T' && bytes[10] != b' ' {
        return None;
    }
    let year = number(0..4)?;
    let month: u32 = number(5..7)?.try_into().ok()?;
    let day: u32 = number(8..10)?.try_into().ok()?;
    let hour = number(11..13)?;
    let minute = number(14..16)?;
    let second = number(17..19)?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let mut seconds =
        days_from_civil(year, month, day) * 86_400 + hour * 3_600 + minute * 60 + second;
    let rest = &text[19..];
    let zone = rest.find(['+', '-']).map(|index| &rest[index..]);
    if let Some(zone) = zone {
        let zone_bytes = zone.as_bytes();
        if zone_bytes.len() >= 6 && zone_bytes[3] == b':' {
            // `get` refuses a range that splits a multi-byte character, so a
            // malformed zone with non-ASCII digits is ignored, not a panic.
            let hours: i64 = zone.get(1..3)?.parse().ok()?;
            let minutes: i64 = zone.get(4..6)?.parse().ok()?;
            if !(0..24).contains(&hours) || !(0..60).contains(&minutes) {
                return None;
            }
            let offset = hours * 3_600 + minutes * 60;
            if zone.starts_with('-') {
                seconds += offset;
            } else {
                seconds -= offset;
            }
        }
    }
    Some(seconds)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_tracks_routes_and_waypoints() {
        let gpx = parse(
            r#"<?xml version="1.0"?>
            <gpx version="1.1" creator="test">
              <wpt lat="52.1" lon="8.1"><name>Start</name></wpt>
              <trk>
                <name>Morning run</name>
                <trkseg>
                  <trkpt lat="52.2" lon="8.2"><ele>10</ele></trkpt>
                  <trkpt lat="52.3" lon="8.3"><name>ignored</name></trkpt>
                </trkseg>
                <trkseg>
                  <trkpt lat="52.4" lon="8.4"/>
                </trkseg>
              </trk>
              <rte>
                <name>Route</name>
                <rtept lat="52.5" lon="8.5"/>
              </rte>
            </gpx>"#,
        );
        assert_eq!(gpx.waypoints.len(), 1);
        assert_eq!(gpx.waypoints[0].name.as_deref(), Some("Start"));
        assert_eq!(gpx.tracks.len(), 1);
        assert_eq!(gpx.tracks[0].name.as_deref(), Some("Morning run"));
        assert_eq!(gpx.tracks[0].segments.len(), 2);
        assert_eq!(gpx.tracks[0].segments[0].len(), 2);
        assert_eq!(gpx.tracks[0].segments[1][0].lat, 52.4);
        assert_eq!(gpx.tracks[0].segments[0][0].elevation, Some(10.0));
        assert_eq!(gpx.tracks[0].segments[0][1].elevation, None);
        assert_eq!(gpx.routes[0].name.as_deref(), Some("Route"));
        assert_eq!(gpx.point_count(), 5);
        assert!(!gpx.is_empty());
    }

    #[test]
    fn trackpoint_times_are_kept() {
        let gpx = parse(
            r#"<gpx><trk><trkseg>
              <trkpt lat="1" lon="2"><time>2026-12-07T10:00:00Z</time></trkpt>
              <trkpt lat="3" lon="4"><time>2026-12-07T10:00:10+01:00</time></trkpt>
              <trkpt lat="5" lon="6"/>
            </trkseg></trk>
            <rte><rtept lat="7" lon="8"><time>2026-12-07 10:00:20</time></rtept></rte></gpx>"#,
        );
        let times: Vec<_> = gpx.tracks[0].segments[0]
            .iter()
            .map(|point| point.time)
            .collect();
        assert_eq!(times[0], parse_time("2026-12-07T10:00:00Z"));
        assert_eq!(times[1], parse_time("2026-12-07T09:00:10Z"));
        assert_eq!(times[2], None);
        assert_eq!(
            gpx.routes[0].points[0].time,
            parse_time("2026-12-07T10:00:20Z")
        );
    }

    #[test]
    fn iso_times_parse_with_zones_and_fractions() {
        let base = parse_time("2026-12-07T10:00:00Z").unwrap();
        assert_eq!(parse_time("2026-12-07T10:00:00").unwrap(), base);
        assert_eq!(parse_time("2026-12-07T10:00:00.500Z").unwrap(), base);
        assert_eq!(parse_time("2026-12-07T11:00:00+01:00").unwrap(), base);
        assert_eq!(parse_time("2026-12-07T05:00:00-05:00").unwrap(), base);
        assert_eq!(parse_time("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_time("2026-13-07T10:00:00Z"), None);
        assert_eq!(parse_time("not a time"), None);
    }

    #[test]
    fn points_without_coordinates_are_skipped() {
        let gpx = parse("<gpx><trk><trkseg><trkpt lat='1'/><trkpt lon='2'/></trkseg></trk></gpx>");
        assert!(gpx.is_empty());
    }

    #[test]
    fn malformed_points_are_skipped_not_stored() {
        // Wrong types, overflowing numbers, NaN and out-of-range coordinates
        // must never reach a layer as a non-finite or impossible position.
        for (lat, lon) in [
            ("abc", "def"),
            ("1e999", "2"),
            ("1", "-1e999"),
            ("NaN", "2"),
            ("1", "inf"),
            ("91", "0"),
            ("0", "-181"),
        ] {
            let gpx = parse(&format!(
                "<gpx><trk><trkseg><trkpt lat='{lat}' lon='{lon}'/></trkseg></trk></gpx>"
            ));
            assert!(gpx.is_empty(), "lat={lat} lon={lon} was kept");
        }
        let gpx = parse("<gpx><wpt lat='52.5' lon='13.4'/></gpx>");
        assert_eq!(gpx.waypoints.len(), 1);
    }

    #[test]
    fn malformed_times_never_panic() {
        let cases = [
            "",
            "not a time",
            "2026-12-07T10:00:00+00:",
            "2026-12-07T10:00:00+00:\u{20ac}",
            "2026-12-07T10:00:00-\u{20ac}:00",
            "2026-12-07T10:00:00+99:99",
            "9999-99-99T99:99:99",
        ];
        for case in cases {
            let _ = parse_time(case);
            let gpx = parse(&format!(
                "<gpx><trk><trkseg><trkpt lat='1' lon='2'><time>{case}</time></trkpt></trkseg></trk></gpx>"
            ));
            assert_eq!(gpx.point_count(), 1, "{case:?}");
        }
    }

    #[test]
    fn deeply_nested_and_truncated_documents_stay_bounded() {
        let deep = format!("<gpx>{}{}", "<a>".repeat(50_000), "</a>".repeat(50_000));
        assert!(parse(&deep).is_empty());
        for text in [
            "",
            "<gpx",
            "<gpx><trk><trkseg><trkpt lat=",
            "<gpx><trkpt lat='1' lon='2'",
            "</trk></gpx>",
            "<gpx>\u{0}\u{1}\u{2}</gpx>",
        ] {
            let _ = parse(text);
        }
    }

    #[test]
    fn an_empty_document_is_empty() {
        let gpx = parse("<gpx></gpx>");
        assert!(gpx.tracks.is_empty());
        assert!(gpx.is_empty());
    }

    fn point(lat: f64, lon: f64, elevation: Option<f64>, time: Option<i64>) -> GpxPoint {
        GpxPoint {
            lat,
            lon,
            elevation,
            time,
        }
    }

    #[test]
    fn a_fixture_with_two_tracks_keeps_both() {
        let gpx = parse(
            r#"<?xml version="1.0" encoding="UTF-8"?>
            <gpx version="1.1" creator="test">
              <trk><name>Morning</name>
                <trkseg>
                  <trkpt lat="47.1000" lon="9.5000"><ele>420</ele><time>2026-12-07T08:00:00Z</time></trkpt>
                  <trkpt lat="47.1010" lon="9.5010"><ele>425</ele><time>2026-12-07T08:01:00Z</time></trkpt>
                  <trkpt lat="47.1020" lon="9.5020"><ele>423</ele><time>2026-12-07T08:02:00Z</time></trkpt>
                </trkseg>
                <trkseg>
                  <trkpt lat="47.1030" lon="9.5030"><ele>430</ele><time>2026-12-07T08:03:00Z</time></trkpt>
                  <trkpt lat="47.1040" lon="9.5040"><ele>435</ele><time>2026-12-07T08:04:00Z</time></trkpt>
                </trkseg>
              </trk>
              <trk><name>Evening</name>
                <trkseg>
                  <trkpt lat="47.1100" lon="9.5100"><ele>410</ele><time>2026-12-07T18:00:00Z</time></trkpt>
                  <trkpt lat="47.1120" lon="9.5120"><ele>405</ele><time>2026-12-07T18:05:00Z</time></trkpt>
                </trkseg>
              </trk>
            </gpx>"#,
        );
        assert_eq!(gpx.tracks.len(), 2);
        assert_eq!(gpx.tracks[0].name.as_deref(), Some("Morning"));
        assert_eq!(gpx.tracks[1].name.as_deref(), Some("Evening"));
        assert_eq!(gpx.tracks[0].point_count(), 5);
        assert_eq!(gpx.tracks[1].point_count(), 2);
        assert_eq!(gpx.tracks[0].segments[0][1].elevation, Some(425.0));
        assert_eq!(gpx.tracks[1].segments[0][1].time, Some(parse_time("2026-12-07T18:05:00Z").unwrap()));
    }

    #[test]
    fn track_statistics_measure_length_time_speed_and_elevation() {
        // 0.001 degrees of longitude on the equator is about 111.2 m.
        let track = GpxTrack {
            name: None,
            segments: vec![vec![
                point(0.0, 0.0, Some(10.0), Some(0)),
                point(0.0, 0.001, Some(20.0), Some(10)),
                point(0.0, 0.002, Some(15.0), Some(20)),
            ]],
        };
        let stats = track.stats();
        assert_eq!(stats.points, 3);
        let step = stats.length / 2.0;
        assert!((step - 111.19).abs() < 0.5, "step {step}");
        assert_eq!(stats.duration, Some(20));
        assert_eq!(stats.moving_time, 20);
        assert!((stats.max_speed.unwrap() - step / 10.0).abs() < 0.01);
        assert!((stats.avg_speed.unwrap() - stats.length / 20.0).abs() < 1e-9);
        assert!((stats.elevation_gain - 10.0).abs() < 1e-9);
        assert!((stats.elevation_loss - 5.0).abs() < 1e-9);
        assert_eq!(stats.min_elevation, Some(10.0));
        assert_eq!(stats.max_elevation, Some(20.0));
    }

    #[test]
    fn standing_still_is_not_moving_time() {
        let track = GpxTrack {
            name: None,
            segments: vec![vec![
                point(0.0, 0.0, None, Some(0)),
                point(0.0, 0.000001, None, Some(100)),
                point(0.0, 0.001, None, Some(110)),
            ]],
        };
        let stats = track.stats();
        // The first pair is 0.11 m in 100 s: below the moving threshold.
        assert_eq!(stats.moving_time, 10);
        assert_eq!(stats.duration, Some(110));
    }

    #[test]
    fn a_track_splits_at_a_point_into_two_tracks() {
        let mut track = GpxTrack {
            name: Some("run".to_owned()),
            segments: vec![
                vec![point(0.0, 0.0, None, None), point(0.0, 0.001, None, None), point(0.0, 0.002, None, None)],
                vec![point(0.0, 0.003, None, None)],
            ],
        };
        let tail = track.split_at(0, 1).expect("split");
        assert_eq!(track.segments.len(), 1);
        assert_eq!(track.segments[0].len(), 2);
        assert_eq!(tail.name.as_deref(), Some("run (2)"));
        assert_eq!(tail.segments.len(), 2);
        assert_eq!(tail.segments[0].len(), 2);
        assert_eq!(tail.segments[0][0].lon, 0.001);
        assert_eq!(tail.segments[1].len(), 1);
        // Splitting at the last point of the last segment is a no-op.
        assert!(track.split_at(0, 1).is_none());
    }

    #[test]
    fn tracks_merge_reverse_and_delete_points() {
        let mut first = GpxTrack {
            name: Some("a".to_owned()),
            segments: vec![vec![point(0.0, 0.0, None, None), point(0.0, 0.001, None, None)]],
        };
        let second = GpxTrack {
            name: Some("b".to_owned()),
            segments: vec![vec![point(0.0, 0.002, None, None)]],
        };
        first.merge(second);
        assert_eq!(first.segments.len(), 2);
        assert_eq!(first.point_count(), 3);
        assert_eq!(first.name.as_deref(), Some("a"));

        first.reverse();
        assert_eq!(first.segments[0][0].lon, 0.002);
        assert_eq!(first.segments[1][0].lon, 0.001);
        assert_eq!(first.segments[1][1].lon, 0.0);

        assert_eq!(first.delete_points(1, 0..1), 1);
        assert_eq!(first.segments[1].len(), 1);
        assert_eq!(first.delete_points(1, 0..1), 1);
        assert_eq!(first.segments.len(), 1, "an emptied segment is dropped");
        assert_eq!(first.delete_points(9, 0..1), 0);
    }

    #[test]
    fn thinning_keeps_the_end_points() {
        // About 111 m between neighbouring points.
        let mut track = GpxTrack {
            name: None,
            segments: vec![vec![
                point(0.0, 0.0, None, None),
                point(0.0, 0.001, None, None),
                point(0.0, 0.002, None, None),
                point(0.0, 0.003, None, None),
            ]],
        };
        assert_eq!(track.thin(150.0), 1);
        assert_eq!(track.point_count(), 3);
        assert_eq!(track.segments[0][0].lon, 0.0);
        assert_eq!(track.segments[0][1].lon, 0.002);
        assert_eq!(track.segments[0][2].lon, 0.003);
        assert_eq!(track.thin(0.0), 0);
    }
}
