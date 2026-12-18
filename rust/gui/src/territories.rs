//! Country and subdivision lookup at a geographic point, ported from JOSM's
//! `Territories`.
//!
//! JOSM ships `resources/data/boundaries.osm` (OSM data, ODbL) with the
//! country outlines, their `ISO3166-1:alpha2` tags and some `ISO3166-2`
//! subdivision codes. This module embeds the same file, parses it lazily on
//! the first lookup, and answers with the codes of every territory containing
//! the point. A bounding-box prefilter keeps the point-in-polygon test to the
//! few candidate rings; JOSM's `GeoPropertyIndex` is the same lookup with a
//! spatial cache.

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use rosm_core::model::DataSet;

use crate::osm::PrimitiveRef;

/// The country boundaries, copied from JOSM's `resources/data/boundaries.osm`;
/// see `resources/README.md` for the attribution.
const BOUNDARIES_OSM: &str = include_str!("../resources/boundaries.osm");

/// The OSM tag with the ISO 3166-1 alpha-2 code.
const ISO3166_1: &str = "ISO3166-1:alpha2";
/// The OSM tag with the ISO 3166-2 subdivision code (e.g. `DE-BE`).
const ISO3166_2: &str = "ISO3166-2";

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

/// Whether the point is inside the territory with the given ISO 3166-1 or
/// ISO 3166-2 code (JOSM's `Territories.isIso3166Code`). An unknown code is
/// not a match.
pub fn is_iso3166_code(code: &str, lat: f64, lon: f64) -> bool {
    TERRITORIES
        .get_or_init(Territories::from_embedded)
        .is_iso3166_code(code, lat, lon)
}

/// Every ISO 3166-1 and ISO 3166-2 code the boundary data knows, sorted.
#[cfg(test)]
pub fn known_iso3166_codes() -> Vec<String> {
    TERRITORIES
        .get_or_init(Territories::from_embedded)
        .known_iso3166_codes()
}

/// Whether the point is inside any of `regions` (JOSM's `latLonInRegions`).
pub fn lat_lon_in_regions(lat: f64, lon: f64, regions: &[String]) -> bool {
    regions
        .iter()
        .any(|region| is_iso3166_code(region, lat, lon))
}

/// The country code to show for a location: the first code that is not a
/// supranational area such as the European Union, which the boundary file
/// also carries as a polygon, and not a subdivision (`AU-ACT`), preferring
/// the ISO3166-1 country code.
pub fn primary_country(codes: &[String]) -> Option<&str> {
    const SUPRANATIONAL: &[&str] = &["EU"];
    let country = |code: &&String| {
        !SUPRANATIONAL.contains(&code.as_str()) && !code.contains('-')
    };
    codes
        .iter()
        .find(country)
        .or_else(|| codes.iter().find(|code| !SUPRANATIONAL.contains(&code.as_str())))
        .or_else(|| codes.first())
        .map(String::as_str)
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

/// The center of a primitive like JOSM's `TagChecker.checkRegions`: a node's
/// coordinate, otherwise the center of the bounding box (a relation's box
/// includes its members recursively). Returns `(lat, lon)`.
pub fn primitive_center(data: &DataSet, primitive: PrimitiveRef) -> Option<(f64, f64)> {
    let mut visited = HashSet::new();
    let (min_lat, min_lon, max_lat, max_lon) = primitive_bbox(data, primitive, &mut visited)?;
    Some(((min_lat + max_lat) / 2.0, (min_lon + max_lon) / 2.0))
}

fn primitive_bbox(
    data: &DataSet,
    primitive: PrimitiveRef,
    visited: &mut HashSet<PrimitiveRef>,
) -> Option<(f64, f64, f64, f64)> {
    if !visited.insert(primitive) {
        return None;
    }
    let add = |bbox: Option<(f64, f64, f64, f64)>, other: Option<(f64, f64, f64, f64)>| {
        match (bbox, other) {
            (Some(a), Some(b)) => Some((
                a.0.min(b.0),
                a.1.min(b.1),
                a.2.max(b.2),
                a.3.max(b.3),
            )),
            (Some(a), None) => Some(a),
            (None, other) => other,
        }
    };
    match primitive {
        PrimitiveRef::Node(id) => data
            .node(id)
            .map(|node| (node.lat, node.lon, node.lat, node.lon)),
        PrimitiveRef::Way(id) => {
            let way = data.way(id)?;
            let mut bbox = None;
            for node in &way.nodes {
                bbox = add(bbox, primitive_bbox(data, PrimitiveRef::Node(*node), visited));
            }
            bbox
        }
        PrimitiveRef::Relation(id) => {
            let relation = data.relation(id)?;
            let mut bbox = None;
            for member in &relation.members {
                let reference = match member.kind.as_str() {
                    "node" => PrimitiveRef::Node(member.id),
                    "way" => PrimitiveRef::Way(member.id),
                    "relation" => PrimitiveRef::Relation(member.id),
                    _ => continue,
                };
                bbox = add(bbox, primitive_bbox(data, reference, visited));
            }
            bbox
        }
    }
}

/// JOSM's `TagChecker.primitiveInRegions`: a node is in the regions (or not,
/// when `exclude` inverts the meaning); a way when any of its nodes is; a
/// relation when any member is, and an incomplete relation is assumed to be
/// (so a partially downloaded object is never reported).
pub fn primitive_in_regions(
    data: &DataSet,
    primitive: PrimitiveRef,
    regions: &[String],
    exclude: bool,
) -> bool {
    match primitive {
        PrimitiveRef::Node(id) => data.node(id).is_some_and(|node| {
            lat_lon_in_regions(node.lat, node.lon, regions) != exclude
        }),
        PrimitiveRef::Way(id) => data.way(id).is_some_and(|way| {
            way.nodes.iter().any(|node| {
                primitive_in_regions(data, PrimitiveRef::Node(*node), regions, exclude)
            })
        }),
        PrimitiveRef::Relation(id) => data.relation(id).is_some_and(|relation| {
            let incomplete = relation.members.iter().any(|member| match member.kind.as_str() {
                "node" => data.node(member.id).is_none(),
                "way" => data.way(member.id).is_none(),
                "relation" => data.relation(member.id).is_none(),
                _ => true,
            });
            if incomplete {
                return true;
            }
            relation.members.iter().any(|member| {
                let reference = match member.kind.as_str() {
                    "node" => PrimitiveRef::Node(member.id),
                    "way" => PrimitiveRef::Way(member.id),
                    _ => PrimitiveRef::Relation(member.id),
                };
                primitive_in_regions(data, reference, regions, exclude)
            })
        }),
    }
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

    /// JOSM's `Territories.isIso3166Code`: whether the point is inside the
    /// territory with `code` (ISO 3166-1 or ISO 3166-2). A point can lie in
    /// several overlapping territories (a country and a subdivision).
    pub fn is_iso3166_code(&self, code: &str, lat: f64, lon: f64) -> bool {
        let code = code.trim();
        self.territories.iter().any(|territory| {
            territory
                .codes
                .iter()
                .any(|candidate| candidate.eq_ignore_ascii_case(code))
                && territory.contains(lon, lat)
        })
    }

    /// Every ISO 3166-1 and ISO 3166-2 code in the boundary data, sorted and
    /// unique (JOSM's `Territories.getKnownIso3166Codes`).
    #[cfg(test)]
    pub fn known_iso3166_codes(&self) -> Vec<String> {
        let mut codes: Vec<String> = self
            .territories
            .iter()
            .flat_map(|territory| territory.codes.iter().cloned())
            .collect();
        codes.sort();
        codes.dedup();
        codes
    }

    /// How many country outlines were parsed.
    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.territories.len()
    }

    #[cfg(test)]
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
    let mut codes = Vec::new();
    for key in [ISO3166_1, ISO3166_2] {
        let Some(value) = tags.get(key) else {
            continue;
        };
        for code in value.split([',', ';']) {
            let code = code.trim().to_ascii_uppercase();
            if !code.is_empty() && !codes.contains(&code) {
                codes.push(code);
            }
        }
    }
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

    #[test]
    fn subdivisions_and_known_codes_come_from_the_boundaries() {
        let territories = territories();
        let known = territories.known_iso3166_codes();
        assert!(known_iso3166_codes().iter().any(|code| code == "DE"));
        for code in ["DE", "US", "AU-ACT", "BE-BRU", "NL-SX"] {
            assert!(known.iter().any(|known| known == code), "{code} in {known:?}");
        }
        // A subdivision outline contains its capital, a different one does not.
        for (code, name, lat, lon) in [
            ("AU-ACT", "Canberra", -35.2809, 149.1300),
            ("BE-BRU", "Brussels", 50.8503, 4.3517),
            ("NL-SX", "Philipsburg", 18.0425, -63.0548),
        ] {
            assert!(
                territories.is_iso3166_code(code, lat, lon),
                "{name} should be in {code}"
            );
        }
        assert!(territories.is_iso3166_code("DE", 52.52, 13.405));
        assert!(!territories.is_iso3166_code("DE", 48.8566, 2.3522));
        assert!(!territories.is_iso3166_code("FR", 52.52, 13.405));
        // A subdivision code never shadows the country in the status bar.
        let brussels = territories.codes_at(50.8503, 4.3517);
        assert!(brussels.iter().any(|code| code == "BE-BRU"), "{brussels:?}");
        assert_eq!(primary_country(&brussels), Some("BE"));
        // An unknown code is never a match (JOSM warns and returns false).
        assert!(!territories.is_iso3166_code("XX", 52.52, 13.405));
        assert!(lat_lon_in_regions(52.52, 13.405, &["FR".to_owned(), "DE".to_owned()]));
        assert!(!lat_lon_in_regions(48.8566, 2.3522, &["DE".to_owned()]));
    }

    #[test]
    fn primitive_in_regions_checks_nodes_ways_relations_and_exclusion() {
        use rosm_core::model::{Member, Node, Relation, Way};
        let mut data = DataSet::default();
        // Berlin is in DE, Paris in FR.
        let mut berlin = Node::new(1, 52.52, 13.405);
        berlin.tags.put("place", "city");
        data.nodes.insert(1, berlin);
        data.nodes.insert(2, Node::new(2, 48.8566, 2.3522));
        let mut way = Way::new(10);
        way.nodes = vec![2, 1];
        data.ways.insert(10, way);
        let mut relation = Relation::new(20);
        relation.members.push(Member {
            kind: "node".to_owned(),
            id: 1,
            role: String::new(),
        });
        data.relations.insert(20, relation);
        let de = vec!["DE".to_owned()];
        let node = PrimitiveRef::Node(1);
        assert!(primitive_in_regions(&data, node, &de, false));
        assert!(!primitive_in_regions(&data, node, &de, true));
        let paris = PrimitiveRef::Node(2);
        assert!(!primitive_in_regions(&data, paris, &de, false));
        assert!(primitive_in_regions(&data, paris, &de, true));
        // A way is in the region when any node is.
        assert!(primitive_in_regions(&data, PrimitiveRef::Way(10), &de, false));
        assert!(primitive_in_regions(&data, PrimitiveRef::Relation(20), &de, false));
        // The bbox center of the way is between the two nodes.
        let center = primitive_center(&data, PrimitiveRef::Way(10)).unwrap();
        assert!((center.0 - 50.6883).abs() < 0.001, "{center:?}");
        // An incomplete relation is assumed to be in a valid area.
        let mut incomplete = Relation::new(21);
        incomplete.members.push(Member {
            kind: "way".to_owned(),
            id: 999,
            role: String::new(),
        });
        data.relations.insert(21, incomplete);
        let fr = vec!["FR".to_owned()];
        assert!(primitive_in_regions(&data, PrimitiveRef::Relation(21), &fr, false));
    }
}
