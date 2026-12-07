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
            + self.routes.iter().map(|route| route.points.len()).sum::<usize>()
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
    })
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
