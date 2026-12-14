//! Country lookup at a geographic point, ported from JOSM's `Territories`.
//!
//! JOSM ships `resources/data/boundaries.osm` (OSM data, ODbL) with the
//! country outlines and their `ISO3166-1:alpha2` tags. This module embeds the
//! same file, parses it lazily on the first lookup, and answers with the codes
//! of every territory containing the point. A bounding-box prefilter keeps the
//! point-in-polygon test to the few candidate rings.

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use rosm_core::model::DataSet;

/// The country boundaries, copied from JOSM's `resources/data/boundaries.osm`;
/// see `resources/README.md` for the attribution.
const BOUNDARIES_OSM: &str = include_str!("../resources/boundaries.osm");

/// The OSM tag with the ISO 3166-1 alpha-2 code.
const ISO3166_1: &str = "ISO3166-1:alpha2";

/// A closed ring of (longitude, latitude) points with its bounding box.
#[derive(Clone, Debug)]
struct Ring {
    points: Vec<(f64, f64)>,
    min_lon: f64,
    min_lat: f64,
    max_lon: f64,
    max_lat: f64,
}

impl Ring {
    /// A ring from node coordinates; fewer than three points is not a polygon.
    fn new(points: Vec<(f64, f64)>) -> Option<Self> {
        if points.len() < 3 {
            return None;
        }
        let mut ring = Self {
            min_lon: f64::INFINITY,
            min_lat: f64::INFINITY,
            max_lon: f64::NEG_INFINITY,
            max_lat: f64::NEG_INFINITY,
            points,
        };
        for (lon, lat) in &ring.points {
            ring.min_lon = ring.min_lon.min(*lon);
            ring.min_lat = ring.min_lat.min(*lat);
            ring.max_lon = ring.max_lon.max(*lon);
            ring.max_lat = ring.max_lat.max(*lat);
        }
        Some(ring)
    }

    /// Whether the point is inside: the bbox first, then a ray cast.
    fn contains(&self, lon: f64, lat: f64) -> bool {
        if lon < self.min_lon || lon > self.max_lon || lat < self.min_lat || lat > self.max_lat
        {
            return false;
        }
        let mut inside = false;
        let mut previous = self.points.len() - 1;
        for current in 0..self.points.len() {
            let (x1, y1) = self.points[current];
            let (x2, y2) = self.points[previous];
            if (y1 > lat) != (y2 > lat) && lon < (x2 - x1) * (lat - y1) / (y2 - y1) + x1 {
                inside = !inside;
            }
            previous = current;
        }
        inside
    }
}

/// One country outline: outer rings minus inner rings (holes/enclaves).
#[derive(Clone, Debug)]
struct Territory {
    codes: Vec<String>,
    name: Option<String>,
    outer: Vec<Ring>,
    inner: Vec<Ring>,
    min_lon: f64,
    min_lat: f64,
    max_lon: f64,
    max_lat: f64,
}

impl Territory {
    fn contains(&self, lon: f64, lat: f64) -> bool {
        if lon < self.min_lon || lon > self.max_lon || lat < self.min_lat || lat > self.max_lat
        {
            return false;
        }
        self.outer.iter().any(|ring| ring.contains(lon, lat))
            && !self.inner.iter().any(|ring| ring.contains(lon, lat))
    }
}

/// The parsed boundaries, built once per process.
#[derive(Debug, Default)]
pub struct Territories {
    territories: Vec<Territory>,
}

static TERRITORIES: OnceLock<Territories> = OnceLock::new();

/// ISO 3166-1 alpha-2 codes of every territory containing the point, sorted.
/// The first lookup parses the embedded boundaries; later ones reuse them.
pub fn country_codes_at(lat: f64, lon: f64) -> Vec<String> {
    TERRITORIES
        .get_or_init(Territories::from_embedded)
        .codes_at(lat, lon)
}

/// The country code to show for a location: the first code that is not a
/// supranational area such as the European Union, which the boundary file
/// also carries as a polygon.
pub fn primary_country(codes: &[String]) -> Option<&str> {
    const SUPRANATIONAL: &[&str] = &["EU"];
    codes
        .iter()
        .find(|code| !SUPRANATIONAL.contains(&code.as_str()))
        .map(String::as_str)
        .or_else(|| codes.first().map(String::as_str))
}

/// The display name of a country code (`DE` -> `Germany`), if the boundaries
/// carry one.
pub fn country_name(code: &str) -> Option<String> {
    let territories = TERRITORIES.get_or_init(Territories::from_embedded);
    territories
        .territories
        .iter()
        .find(|territory| territory.codes.iter().any(|candidate| candidate == code))
        .and_then(|territory| territory.name.clone())
}

impl Territories {
    /// Parses the embedded `boundaries.osm`. A parse failure is reported on
    /// stderr and leaves an empty lookup rather than crashing the editor.
    pub fn from_embedded() -> Self {
        let data = match rosm_core::formats::parse_osm(BOUNDARIES_OSM.as_bytes()) {
            Ok(data) => data,
            Err(error) => {
                eprintln!("warning: could not parse the country boundaries: {error}");
                return Self::default();
            }
        };
        Self::from_data(&data)
    }

    /// Builds the lookup from an OSM data set: tagged ways are outlines
    /// themselves, tagged multipolygon relations assemble their members.
    pub fn from_data(data: &DataSet) -> Self {
        let coords: HashMap<i64, (f64, f64)> = data
            .node_ids()
            .filter_map(|id| data.node(id).map(|node| (id, (node.lon, node.lat))))
            .collect();
        let way_points = |id: i64| -> Vec<i64> {
            data.way(id)
                .map(|way| way.nodes.clone())
                .unwrap_or_default()
        };
        let mut territories = Vec::new();
        for id in data.way_ids() {
            let Some(way) = data.way(id) else { continue };
            let Some(codes) = iso_codes(&way.tags) else {
                continue;
            };
            let points = ring_coords(&way.nodes, &coords);
            if let Some(ring) = Ring::new(points) {
                territories.push(Territory::new(
                    codes,
                    name_of(&way.tags),
                    vec![ring],
                    Vec::new(),
                ));
            }
        }
        for id in data.relation_ids() {
            let Some(relation) = data.relation(id) else {
                continue;
            };
            let Some(codes) = iso_codes(&relation.tags) else {
                continue;
            };
            let mut outer_segments = Vec::new();
            let mut inner_segments = Vec::new();
            for member in &relation.members {
                if member.kind != "way" {
                    continue;
                }
                let points = way_points(member.id);
                if points.is_empty() {
                    continue;
                }
                if member.role == "inner" {
                    inner_segments.push(points);
                } else {
                    outer_segments.push(points);
                }
            }
            let outer = assembled_rings(outer_segments, &coords);
            let inner = assembled_rings(inner_segments, &coords);
            if !outer.is_empty() {
                territories.push(Territory::new(codes, name_of(&relation.tags), outer, inner));
            }
        }
        Self { territories }
    }

    /// Every code whose territory contains the point, sorted and unique.
    pub fn codes_at(&self, lat: f64, lon: f64) -> Vec<String> {
        let mut codes = HashSet::new();
        for territory in &self.territories {
            if territory.contains(lon, lat) {
                codes.extend(territory.codes.iter().cloned());
            }
        }
        let mut codes: Vec<String> = codes.into_iter().collect();
        codes.sort();
        codes
    }

    /// How many country outlines were parsed.
    pub fn len(&self) -> usize {
        self.territories.len()
    }

    pub fn is_empty(&self) -> bool {
        self.territories.is_empty()
    }
}

impl Territory {
    fn new(codes: Vec<String>, name: Option<String>, outer: Vec<Ring>, inner: Vec<Ring>) -> Self {
        let mut territory = Self {
            codes,
            name,
            outer,
            inner,
            min_lon: f64::INFINITY,
            min_lat: f64::INFINITY,
            max_lon: f64::NEG_INFINITY,
            max_lat: f64::NEG_INFINITY,
        };
        for ring in territory.outer.iter().chain(territory.inner.iter()) {
            territory.min_lon = territory.min_lon.min(ring.min_lon);
            territory.min_lat = territory.min_lat.min(ring.min_lat);
            territory.max_lon = territory.max_lon.max(ring.max_lon);
            territory.max_lat = territory.max_lat.max(ring.max_lat);
        }
        territory
    }
}

fn iso_codes(tags: &rosm_core::model::Tags) -> Option<Vec<String>> {
    let value = tags.get(ISO3166_1)?;
    let codes: Vec<String> = value
        .split([',', ';'])
        .map(|code| code.trim().to_ascii_uppercase())
        .filter(|code| !code.is_empty())
        .collect();
    (!codes.is_empty()).then_some(codes)
}

fn name_of(tags: &rosm_core::model::Tags) -> Option<String> {
    tags.get("name:en")
        .or_else(|| tags.get("name"))
        .map(str::to_owned)
}

/// Joins way segments sharing endpoints into closed rings. Segments that
/// never close are dropped (an incomplete outline cannot be tested reliably).
fn assembled_rings(segments: Vec<Vec<i64>>, coords: &HashMap<i64, (f64, f64)>) -> Vec<Ring> {
    let mut pending = segments;
    let mut rings = Vec::new();
    while let Some(mut current) = pending.pop() {
        loop {
            if current.len() >= 4 && current.first() == current.last() {
                rings.extend(Ring::new(ring_coords(&current, coords)));
                break;
            }
            let Some((position, next)) = pending.iter().enumerate().find_map(|(index, next)| {
                let (first, last) = (next.first(), next.last());
                let joins = first == current.first()
                    || first == current.last()
                    || last == current.first()
                    || last == current.last();
                joins.then(|| (index, next.clone()))
            }) else {
                break;
            };
            pending.remove(position);
            current = join_segments(current, next);
        }
    }
    rings
}

fn join_segments(current: Vec<i64>, next: Vec<i64>) -> Vec<i64> {
    match (current.first(), current.last(), next.first(), next.last()) {
        (_, Some(last), Some(first), _) if last == first => {
            let mut joined = current;
            joined.extend(next.into_iter().skip(1));
            joined
        }
        (_, Some(last), _, Some(last_next)) if last == last_next => {
            let mut joined = current;
            joined.extend(next.into_iter().rev().skip(1));
            joined
        }
        (Some(first), _, _, Some(last_next)) if first == last_next => {
            let mut joined = next;
            joined.extend(current.into_iter().skip(1));
            joined
        }
        (Some(first), _, Some(first_next), _) if first == first_next => {
            let mut joined: Vec<i64> = next.into_iter().rev().collect();
            joined.extend(current.into_iter().skip(1));
            joined
        }
        _ => current,
    }
}

fn ring_coords(nodes: &[i64], coords: &HashMap<i64, (f64, f64)>) -> Vec<(f64, f64)> {
    nodes.iter().filter_map(|id| coords.get(id).copied()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn territories() -> Territories {
        Territories::from_embedded()
    }

    #[test]
    fn known_cities_resolve_to_their_countries() {
        let territories = territories();
        assert!(!territories.is_empty());
        assert!(territories.len() > 200, "{} outlines", territories.len());
        for (name, lat, lon, expected) in [
            ("Berlin", 52.5200, 13.4050, "DE"),
            ("Vienna", 48.2082, 16.3738, "AT"),
            ("Zurich", 47.3769, 8.5417, "CH"),
            ("Rome", 41.9028, 12.4964, "IT"),
        ] {
            let codes = territories.codes_at(lat, lon);
            assert!(
                codes.iter().any(|code| code == expected),
                "{name} should be in {expected}, got {codes:?}"
            );
        }
        // Rome also lies in the European Union polygon; the country wins.
        let rome = territories.codes_at(41.9028, 12.4964);
        assert!(rome.iter().any(|code| code == "EU"), "{rome:?}");
        assert_eq!(primary_country(&rome), Some("IT"));
        assert_eq!(primary_country(&[]), None);
    }

    #[test]
    fn a_point_in_the_sea_has_no_country() {
        let territories = territories();
        // The Atlantic point (0, -30) is inside Brazil's coarse outline in
        // JOSM's own boundary data, so use the open Pacific.
        let pacific = territories.codes_at(0.0, -140.0);
        assert!(pacific.is_empty(), "Pacific point matched {pacific:?}");
        let south = territories.codes_at(-40.0, -140.0);
        assert!(south.is_empty(), "South Pacific point matched {south:?}");
    }

    #[test]
    fn country_names_come_from_the_boundaries() {
        assert_eq!(country_name("DE").as_deref(), Some("Germany"));
        assert_eq!(country_name("AT").as_deref(), Some("Austria"));
        assert_eq!(country_name("XX"), None);
    }

    #[test]
    fn the_first_lookup_parses_under_a_second_and_later_ones_are_cached() {
        let start = Instant::now();
        let territories = Territories::from_embedded();
        let first_codes = territories.codes_at(52.52, 13.405);
        let first = start.elapsed();
        assert_eq!(first_codes.first().map(String::as_str), Some("DE"));
        assert!(
            first < std::time::Duration::from_secs(1),
            "the first lookup took {first:?}"
        );
        let start = Instant::now();
        for _ in 0..100 {
            let _ = territories.codes_at(48.2082, 16.3738);
        }
        let later = start.elapsed();
        assert!(
            later < std::time::Duration::from_millis(500),
            "100 cached lookups took {later:?}"
        );
    }
}
