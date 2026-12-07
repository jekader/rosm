//! GPX import: tracks, routes and waypoints from a GPX file.
//!
//! GPX is XML, so this reuses the flat scanner from [`crate::xml`]; only the
//! geometry and names are kept (elevation, time and the rest are ignored).

use std::io;
use std::path::Path;

use crate::xml;

/// One point of a track or route.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GpxPoint {
    pub lat: f64,
    pub lon: f64,
    /// Seconds since the Unix epoch, from the point's `<time>` element.
    pub time: Option<i64>,
}

/// A named track: one or more segments of points.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GpxTrack {
    pub name: Option<String>,
    pub segments: Vec<Vec<GpxPoint>>,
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
    Some(GpxPoint {
        lat: element.attr("lat")?.parse().ok()?,
        lon: element.attr("lon")?.parse().ok()?,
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
            let hours: i64 = zone[1..3].parse().ok()?;
            let minutes: i64 = zone[4..6].parse().ok()?;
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
    fn an_empty_document_is_empty() {
        let gpx = parse("<gpx></gpx>");
        assert!(gpx.tracks.is_empty());
        assert!(gpx.is_empty());
    }
}
