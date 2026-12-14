//! JOSM's imagery provider catalogue: parse the GeoJSON index, cache it in the
//! config directory and refresh it in the background.
//!
//! JOSM publishes its imagery index at [`CATALOGUE_URL`] as a GeoJSON
//! `FeatureCollection`: one `Feature` per provider, with the provider fields
//! under `properties` and a per-provider bounds polygon. The catalogue is a
//! cache, never a startup requirement: the built-in service list is the
//! fallback when no copy exists, and a fetch only ever replaces the list when
//! it succeeds.
//!
//! Nothing here touches the network in a test: [`Catalogue::from_body`] and
//! the cache functions work on text, and the one fetch function is only
//! called from the background thread the UI starts.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};

use crate::imagery::{ImageryPreset, ImagerySource, builtin_presets};

/// JOSM's own imagery index, as GeoJSON. (The old `?format=json` URL now
/// answers 404; JOSM moved the index to GeoJSON.)
pub const CATALOGUE_URL: &str = "https://josm.openstreetmap.de/maps?format=geojson";
/// The cache file name under `<config>/rosm/`.
pub const CACHE_FILE_NAME: &str = "imagery-catalogue.json";
/// The largest catalogue body read into memory; the real one is about 9 MiB.
pub const MAX_CATALOGUE_BYTES: usize = 32 * 1024 * 1024;
/// The longest the parser runs before it gives up. It runs on the fetch
/// thread, so this is a sanity cap, not a UI deadline.
pub const DEFAULT_PARSE_BUDGET: std::time::Duration = std::time::Duration::from_secs(10);

/// One imagery provider from JOSM's index.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub id: String,
    pub name: String,
    /// JOSM's `type`: `tms`, `wms`, `bing`, `scanex`, `wmts`, ...
    pub kind: String,
    /// The URL template as the catalogue wrote it (JOSM placeholders).
    pub url: String,
    pub attribution: Option<String>,
    pub attribution_url: Option<String>,
    pub permission_ref: Option<String>,
    /// ISO 3166-1 alpha-2 codes, upper-cased; empty means worldwide.
    pub country_codes: Vec<String>,
    pub lang: Option<String>,
    /// JOSM categories, most general first, e.g. `photo` or `photo.StreetSide`.
    pub categories: Vec<String>,
    pub icon: Option<String>,
    /// The provider's own geographic bounds from the GeoJSON geometry, when
    /// it has one. Used to narrow worldwide entries to the current view.
    pub bounds: Option<Bbox>,
    /// The coverage polygons from the GeoJSON geometry. Empty means the
    /// provider covers the whole world.
    pub coverage: Coverage,
    /// Subdomains of a JOSM `{switch:...}` placeholder; ROSM's `{s}` picks
    /// from them.
    pub subdomains: Vec<String>,
    /// Marked as a default provider by JOSM.
    pub default: bool,
    /// Marked as one of the best providers by JOSM.
    pub best: bool,
    /// The lowest tile zoom this provider serves (`min_zoom`), when it says.
    pub min_zoom: Option<u32>,
    /// The highest tile zoom this provider serves (`max_zoom`), when it says.
    pub max_zoom: Option<u32>,
}

/// A geographic bounding box in degrees (longitude first, like GeoJSON).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bbox {
    pub min_lon: f64,
    pub min_lat: f64,
    pub max_lon: f64,
    pub max_lat: f64,
}

impl Bbox {
    fn empty() -> Self {
        Self {
            min_lon: f64::INFINITY,
            min_lat: f64::INFINITY,
            max_lon: f64::NEG_INFINITY,
            max_lat: f64::NEG_INFINITY,
        }
    }

    fn extend(&mut self, lon: f64, lat: f64) {
        self.min_lon = self.min_lon.min(lon);
        self.min_lat = self.min_lat.min(lat);
        self.max_lon = self.max_lon.max(lon);
        self.max_lat = self.max_lat.max(lat);
    }

    fn finish(self) -> Option<Self> {
        (self.min_lon <= self.max_lon && self.min_lat <= self.max_lat).then_some(self)
    }

    /// Whether the point lies in the box; the view centre comes as (lat, lon).
    pub fn contains(&self, lon: f64, lat: f64) -> bool {
        lon >= self.min_lon
            && lon <= self.max_lon
            && lat >= self.min_lat
            && lat <= self.max_lat
    }

    /// Whether the box shares any point with `rect` (touching counts).
    pub fn intersects(&self, rect: GeoRect) -> bool {
        self.min_lon <= rect.max_lon
            && self.max_lon >= rect.min_lon
            && self.min_lat <= rect.max_lat
            && self.max_lat >= rect.min_lat
    }
}

/// A longitude/latitude rectangle: one downloaded area, or a map view.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GeoRect {
    pub min_lon: f64,
    pub min_lat: f64,
    pub max_lon: f64,
    pub max_lat: f64,
}

impl GeoRect {
    /// A rectangle from its corners, normalised so min <= max on both axes.
    pub fn new(min_lon: f64, min_lat: f64, max_lon: f64, max_lat: f64) -> Self {
        Self {
            min_lon: min_lon.min(max_lon),
            min_lat: min_lat.min(max_lat),
            max_lon: min_lon.max(max_lon),
            max_lat: min_lat.max(max_lat),
        }
    }

    pub fn contains(&self, lon: f64, lat: f64) -> bool {
        lon >= self.min_lon
            && lon <= self.max_lon
            && lat >= self.min_lat
            && lat <= self.max_lat
    }

    fn corners(self) -> [(f64, f64); 4] {
        [
            (self.min_lon, self.min_lat),
            (self.max_lon, self.min_lat),
            (self.max_lon, self.max_lat),
            (self.min_lon, self.max_lat),
        ]
    }

    fn edges(self) -> [((f64, f64), (f64, f64)); 4] {
        let corners = self.corners();
        [
            (corners[0], corners[1]),
            (corners[1], corners[2]),
            (corners[2], corners[3]),
            (corners[3], corners[0]),
        ]
    }
}

/// One ring of a GeoJSON polygon: (longitude, latitude) vertices, outer ring
/// first and then the holes.
pub type Ring = Vec<(f64, f64)>;

/// One GeoJSON polygon: the outer ring followed by its holes.
pub type Polygon = Vec<Ring>;

/// A provider's coverage: every polygon of a GeoJSON Polygon or MultiPolygon.
/// Empty means worldwide coverage (the feature had no geometry).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Coverage {
    pub polygons: Vec<Polygon>,
}

impl Coverage {
    pub fn is_empty(&self) -> bool {
        self.polygons.is_empty()
    }

    /// The bounding box of every ring, for display and a cheap prefilter.
    pub fn bounds(&self) -> Option<Bbox> {
        let mut bbox = Bbox::empty();
        for polygon in &self.polygons {
            for ring in polygon {
                for &(lon, lat) in ring {
                    bbox.extend(lon, lat);
                }
            }
        }
        bbox.finish()
    }

    /// Whether the coverage shares any point with `rect`. A provider whose
    /// country polygon merely shares a bounding box with the rectangle is not
    /// a match: after the bbox prefilter the rings are tested exactly (a
    /// rectangle corner inside the polygon, a ring vertex inside the
    /// rectangle, or a ring edge crossing a rectangle edge).
    pub fn intersects_rect(&self, rect: GeoRect) -> bool {
        self.polygons
            .iter()
            .any(|polygon| polygon_intersects_rect(polygon, rect))
    }
}

fn polygon_intersects_rect(rings: &[Ring], rect: GeoRect) -> bool {
    let mut bbox = Bbox::empty();
    for ring in rings {
        for &(lon, lat) in ring {
            bbox.extend(lon, lat);
        }
    }
    let Some(bbox) = bbox.finish() else {
        return false;
    };
    if !bbox.intersects(rect) {
        return false;
    }
    // A ring vertex inside the rectangle (or on its edge).
    if rings
        .iter()
        .any(|ring| ring.iter().any(|&(lon, lat)| rect.contains(lon, lat)))
    {
        return true;
    }
    // A rectangle corner inside the polygon (this also covers a polygon that
    // contains the whole rectangle, holes included).
    if rect
        .corners()
        .into_iter()
        .any(|(lon, lat)| point_in_polygon(rings, lon, lat))
    {
        return true;
    }
    // Edges crossing: the only remaining way two shapes overlap when neither
    // contains a vertex of the other.
    rings.iter().any(|ring| {
        ring_edges(ring).any(|(a, b)| {
            rect.edges()
                .into_iter()
                .any(|(c, d)| segments_intersect(a, b, c, d))
        })
    })
}

/// The edges of a ring, including the closing edge from the last vertex to the
/// first (GeoJSON repeats the first vertex, but not every source does).
fn ring_edges(ring: &Ring) -> impl Iterator<Item = ((f64, f64), (f64, f64))> + '_ {
    let closing = ring
        .first()
        .zip(ring.last())
        .filter(|(first, last)| first != last)
        .map(|(first, last)| (*first, *last));
    ring.windows(2)
        .map(|pair| (pair[0], pair[1]))
        .chain(closing)
}

/// Even-odd point-in-polygon over all rings: inside the outer ring and outside
/// every hole.
fn point_in_polygon(rings: &[Ring], lon: f64, lat: f64) -> bool {
    rings
        .iter()
        .filter(|ring| point_in_ring(ring, lon, lat))
        .count()
        % 2
        == 1
}

fn point_in_ring(ring: &Ring, x: f64, y: f64) -> bool {
    let mut inside = false;
    let Some(&last) = ring.last() else {
        return false;
    };
    let mut previous = last;
    for &current in ring {
        let (x1, y1) = previous;
        let (x2, y2) = current;
        if (y1 > y) != (y2 > y) && x < (x2 - x1) * (y - y1) / (y2 - y1) + x1 {
            inside = !inside;
        }
        previous = current;
    }
    inside
}

fn segments_intersect(a: (f64, f64), b: (f64, f64), c: (f64, f64), d: (f64, f64)) -> bool {
    let orient = |p: (f64, f64), q: (f64, f64), r: (f64, f64)| {
        (q.0 - p.0) * (r.1 - p.1) - (q.1 - p.1) * (r.0 - p.0)
    };
    let on_segment = |p: (f64, f64), q: (f64, f64), r: (f64, f64)| {
        r.0 >= p.0.min(q.0)
            && r.0 <= p.0.max(q.0)
            && r.1 >= p.1.min(q.1)
            && r.1 <= p.1.max(q.1)
    };
    let o1 = orient(a, b, c);
    let o2 = orient(a, b, d);
    let o3 = orient(c, d, a);
    let o4 = orient(c, d, b);
    let opposite = |x: f64, y: f64| (x > 0.0 && y < 0.0) || (x < 0.0 && y > 0.0);
    if opposite(o1, o2) && opposite(o3, o4) {
        return true;
    }
    (o1 == 0.0 && on_segment(a, b, c))
        || (o2 == 0.0 && on_segment(a, b, d))
        || (o3 == 0.0 && on_segment(c, d, a))
        || (o4 == 0.0 && on_segment(c, d, b))
}

impl Entry {
    /// Whether this provider is relevant for the downloaded areas in
    /// `extent`: a provider without geometry covers the whole world and is
    /// always relevant, otherwise one of its polygons must intersect one of
    /// the areas. With no downloaded area only worldwide providers remain,
    /// unless `show_all` overrides the filter.
    pub fn available_for(&self, extent: &[GeoRect], show_all: bool) -> bool {
        if show_all {
            return true;
        }
        if self.coverage.is_empty() {
            return true;
        }
        if extent.is_empty() {
            return false;
        }
        extent
            .iter()
            .any(|rect| self.coverage.intersects_rect(*rect))
    }
}


impl Entry {
    /// The URL in the placeholders ROSM understands: JOSM writes `{zoom}`
    /// where ROSM writes `{z}`, and `{switch:a,b,c}` for subdomains.
    pub fn rosm_url(&self) -> String {
        normalize_josm_url(&self.url)
    }

    /// The top-level category, or `other` when the entry names none.
    pub fn category(&self) -> String {
        top_category(self.categories.first().map(String::as_str).unwrap_or(""))
    }

    /// Whether the entry can become a layer today, or why not. Unsupported
    /// types stay in the list so the reason is visible instead of the provider
    /// silently disappearing.
    pub fn availability(&self) -> Result<(), String> {
        match self.kind.as_str() {
            "tms" | "wms" | "" => {}
            other => return Err(format!("The imagery type '{other}' is not supported yet")),
        }
        let url = self.rosm_url();
        if let Some(placeholder) = unsupported_placeholder(&url) {
            if placeholder == "apikey" {
                return Err("This provider needs an API key".to_owned());
            }
            return Err(format!(
                "The URL placeholder {{{placeholder}}} is not supported"
            ));
        }
        ImagerySource::from_url(&url)
            .map(|_| ())
            .map_err(|error| format!("Unusable URL: {error}"))
    }

    /// Why the provider cannot be used at tile zoom `zoom`, or `Ok(())` when
    /// it is inside its `min_zoom`/`max_zoom` range (or names no range).
    pub fn zoom_availability(&self, zoom: u32) -> Result<(), String> {
        if let Some(min) = self.min_zoom
            && zoom < min
        {
            return Err(format!(
                "Only available from zoom {min} (the map is at zoom {zoom})"
            ));
        }
        if let Some(max) = self.max_zoom
            && zoom > max
        {
            return Err(format!(
                "Only available up to zoom {max} (the map is at zoom {zoom})"
            ));
        }
        Ok(())
    }

    /// Whether the provider serves tiles at `zoom`.
    pub fn available_at_zoom(&self, zoom: u32) -> bool {
        self.zoom_availability(zoom).is_ok()
    }

    /// The provider's zoom range as `min-max`, `min-`, `-max`, or `None`.
    pub fn zoom_range(&self) -> Option<String> {
        match (self.min_zoom, self.max_zoom) {
            (None, None) => None,
            (Some(min), Some(max)) => Some(format!("{min}-{max}")),
            (Some(min), None) => Some(format!("{min}-")),
            (None, Some(max)) => Some(format!("-{max}")),
        }
    }

    /// Whether the provider applies anywhere (no country restriction).
    pub fn is_global(&self) -> bool {        self.country_codes.is_empty()
            || self
                .country_codes
                .iter()
                .any(|code| matches!(code.as_str(), "GLOBAL" | "001"))
    }

    /// Whether the provider names `country` (an ISO 3166-1 alpha-2 code).
    pub fn matches_country(&self, country: &str) -> bool {
        let country = country.trim().to_ascii_uppercase();
        self.country_codes.iter().any(|code| code == &country)
    }

    /// Whether the entry belongs in "Suggested for this location": a country
    /// match, a worldwide entry whose bounds contain the centre, or one JOSM
    /// marks default/best.
    pub fn is_suggested(&self, country: Option<&str>, center: Option<(f64, f64)>) -> bool {
        if self.availability().is_err() {
            return false;
        }
        if country.is_some_and(|code| self.matches_country(code)) || self.default || self.best {
            return true;
        }
        if self.is_global() {
            // A worldwide provider with its own bounds is only suggested
            // inside them; without bounds it applies everywhere.
            return match (self.bounds, center) {
                (Some(bounds), Some((lat, lon))) => bounds.contains(lon, lat),
                _ => true,
            };
        }
        false
    }

    /// Short tag list for the provider row, e.g. `tms · DE · photo · z8-20`.
    pub fn short_meta(&self) -> String {
        let mut parts = vec![if self.kind.is_empty() {
            "unknown".to_owned()
        } else {
            self.kind.clone()
        }];
        if !self.country_codes.is_empty() {
            parts.push(self.country_codes.join(","));
        }
        if let Some(category) = self.categories.first() {
            parts.push(category.clone());
        }
        if let Some(range) = self.zoom_range() {
            parts.push(format!("z{range}"));
        }
        parts.join(" · ")
    }
}

/// Turns JOSM placeholders into ROSM ones. Unknown placeholders are left in
/// place; [`Entry::availability`] decides whether the result is usable.
pub fn normalize_josm_url(url: &str) -> String {
    let mut out = url.trim().replace("{zoom}", "{z}");
    // `{switch:a,b,c}` picks one subdomain per tile; ROSM's `{s}` does the
    // same from the layer's subdomain list (see [`josm_subdomains`]).
    while let Some(start) = out.find("{switch:") {
        let Some(end) = out[start..].find('}').map(|end| start + end) else {
            break;
        };
        out.replace_range(start..=end, "{s}");
    }
    out
}

/// The values of the first JOSM `{switch:...}` placeholder, in order.
pub fn josm_subdomains(url: &str) -> Vec<String> {
    let Some(start) = url.find("{switch:") else {
        return Vec::new();
    };
    let Some(end) = url[start..].find('}').map(|end| start + end) else {
        return Vec::new();
    };
    url[start + "{switch:".len()..end]
        .split(',')
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .collect()
}

/// The first `{...}` placeholder the tile engine cannot fill, if any.
fn unsupported_placeholder(url: &str) -> Option<String> {
    const FILLED: &[&str] = &[
        "z", "x", "y", "-y", "s", "bbox", "minx", "miny", "maxx", "maxy", "width", "height",
        "proj", "srs", "wkid",
    ];
    let mut rest = url;
    while let Some(start) = rest.find('{') {
        let Some(end) = rest[start..].find('}').map(|end| start + end) else {
            break;
        };
        let name = &rest[start + 1..end];
        if !FILLED.contains(&name) {
            return Some(name.to_owned());
        }
        rest = &rest[end + 1..];
    }
    None
}

/// The first segment of a dotted category id, or `other` for an empty one.
pub fn top_category(category: &str) -> String {
    let first = category.split('.').next().unwrap_or("").trim();
    if first.is_empty() {
        "other".to_owned()
    } else {
        first.to_ascii_lowercase()
    }
}

/// A display label for a top-level category id.
pub fn category_label(id: &str) -> String {
    match id {
        "photo" => "Photo".to_owned(),
        "map" => "Map".to_owned(),
        "cadastre" => "Cadastre".to_owned(),
        "topo" => "Topo".to_owned(),
        "historicmap" => "Historic map".to_owned(),
        "osmbasedmap" => "OSM-based map".to_owned(),
        "other" => "Other".to_owned(),
        other => {
            let mut chars = other.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                None => "Other".to_owned(),
            }
        }
    }
}

/// The top-level categories present in `entries`, sorted by id.
pub fn category_ids(entries: &[Entry]) -> Vec<String> {
    let mut ids: Vec<String> = entries.iter().map(Entry::category).collect();
    ids.sort();
    ids.dedup();
    ids
}

/// Indices per top-level category, in catalogue order.
pub fn group_by_category(entries: &[Entry]) -> Vec<(String, Vec<usize>)> {
    let mut groups: Vec<(String, Vec<usize>)> = Vec::new();
    for (index, entry) in entries.iter().enumerate() {
        let category = entry.category();
        match groups.iter_mut().find(|(id, _)| id == &category) {
            Some((_, members)) => members.push(index),
            None => groups.push((category, vec![index])),
        }
    }
    groups.sort_by(|a, b| a.0.cmp(&b.0));
    groups
}

/// [`group_by_category`] keeping only providers relevant for the downloaded
/// `extent`; a category with no provider left is dropped.
pub fn available_groups(
    entries: &[Entry],
    extent: &[GeoRect],
    show_all: bool,
) -> Vec<(String, Vec<usize>)> {
    group_by_category(entries)
        .into_iter()
        .filter_map(|(category, indices)| {
            let kept: Vec<usize> = indices
                .into_iter()
                .filter(|index| entries[*index].available_for(extent, show_all))
                .collect();
            (!kept.is_empty()).then_some((category, kept))
        })
        .collect()
}


/// Suggested provider indices for a location: country matches first, then
/// worldwide/default/best entries, each alphabetically, keeping only the
/// providers relevant for the downloaded `extent`.
pub fn suggestions(
    entries: &[Entry],
    country: Option<&str>,
    center: Option<(f64, f64)>,
    extent: &[GeoRect],
    show_all: bool,
) -> Vec<usize> {
    let mut local: Vec<usize> = Vec::new();
    let mut global: Vec<usize> = Vec::new();
    for (index, entry) in entries.iter().enumerate() {
        if entry.availability().is_err() || !entry.available_for(extent, show_all) {
            continue;
        }
        if country.is_some_and(|code| entry.matches_country(code)) {
            local.push(index);
        } else if entry.is_suggested(country, center) {
            global.push(index);
        }
    }
    let by_name = |entries: &[Entry], indices: &mut Vec<usize>| {
        indices.sort_by_key(|index| entries[*index].name.to_ascii_lowercase());
    };
    by_name(entries, &mut local);
    by_name(entries, &mut global);
    local.extend(global);
    local
}

/// Whether any usable provider is specific to `country`.
pub fn has_country_match(entries: &[Entry], country: Option<&str>) -> bool {
    country.is_some_and(|country| {
        entries
            .iter()
            .any(|entry| entry.availability().is_ok() && entry.matches_country(country))
    })
}

/// The parsed provider list, with the metadata of the copy it came from.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Catalogue {
    pub entries: Vec<Entry>,
    /// Entries skipped because a required field was missing or the wrong type.
    pub malformed: usize,
    /// The server body this was parsed from, when it came from JSON; the
    /// cache write keeps it verbatim. `None` for the built-in fallback.
    pub body: Option<String>,
    /// When the cached copy was fetched, in Unix seconds.
    pub fetched_at: Option<u64>,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    /// True when no cache was available and the built-in list is shown.
    pub fallback: bool,
}

impl Catalogue {
    /// The built-in services as catalogue entries, for the no-cache case.
    pub fn builtin_fallback() -> Self {
        let entries = builtin_presets()
            .into_iter()
            .map(|preset| entry_from_preset(&preset))
            .collect();
        Self {
            entries,
            malformed: 0,
            body: None,
            fetched_at: None,
            etag: None,
            last_modified: None,
            fallback: true,
        }
    }

    /// Parses the server's GeoJSON body. A malformed feature is counted and
    /// skipped; a body that is not a feature list at all is an error. The old
    /// `maps` array shape is still accepted so an existing cache keeps working.
    pub fn from_body(
        body: &str,
        fetched_at: Option<u64>,
        etag: Option<String>,
        last_modified: Option<String>,
    ) -> Result<Self, String> {
        Self::from_body_with_budget(
            body,
            fetched_at,
            etag,
            last_modified,
            DEFAULT_PARSE_BUDGET,
        )
    }

    /// [`Self::from_body`] with an explicit time budget. The parse runs on the
    /// background catalogue thread, so exceeding it is reported, not a freeze.
    pub fn from_body_with_budget(
        body: &str,
        fetched_at: Option<u64>,
        etag: Option<String>,
        last_modified: Option<String>,
        budget: std::time::Duration,
    ) -> Result<Self, String> {
        let started = std::time::Instant::now();
        let expired = || {
            format!(
                "Parsing the imagery catalogue took longer than {:.1} s",
                budget.as_secs_f64()
            )
        };
        let value: serde_json::Value =
            serde_json::from_str(body).map_err(|error| format!("Not JSON: {error}"))?;
        if started.elapsed() > budget {
            return Err(expired());
        }
        let maps = features_of(&value)?;
        let mut entries = Vec::with_capacity(maps.len());
        let mut malformed = 0;
        for map in maps {
            if started.elapsed() > budget {
                return Err(expired());
            }
            match parse_entry(map) {
                Some(entry) => entries.push(entry),
                None => malformed += 1,
            }
        }
        Ok(Self {
            entries,
            malformed,
            body: Some(body.to_owned()),
            fetched_at,
            etag,
            last_modified,
            fallback: false,
        })
    }

    /// The cache age at `now`, in seconds.
    pub fn age_seconds(&self, now: u64) -> Option<u64> {
        self.fetched_at.map(|fetched| now.saturating_sub(fetched))
    }

    /// A short age for the menu label and the source dialog.
    pub fn age_label(&self, now: u64) -> String {
        match self.age_seconds(now) {
            Some(age) => age_text(age),
            None => "never fetched".to_owned(),
        }
    }

    /// The number of entries that can become a layer.
    pub fn usable_count(&self) -> usize {
        self.entries
            .iter()
            .filter(|entry| entry.availability().is_ok())
            .count()
    }

    /// The number of entries whose JOSM type ROSM does not render.
    pub fn unknown_type_count(&self) -> usize {
        self.entries
            .iter()
            .filter(|entry| !matches!(entry.kind.as_str(), "tms" | "wms" | ""))
            .count()
    }

    /// One entry as the older preset type, so both provider lists share the
    /// Add imagery dialog.
    pub fn preset(&self, index: usize) -> Option<ImageryPreset> {
        let entry = self.entries.get(index)?;
        Some(ImageryPreset {
            name: entry.name.clone(),
            url: entry.rosm_url(),
            attribution: entry.attribution.clone(),
            kind: Some(entry.kind.clone()),
        })
    }
}

fn entry_from_preset(preset: &ImageryPreset) -> Entry {
    Entry {
        id: preset.name.to_ascii_lowercase().replace(' ', "-"),
        name: preset.name.clone(),
        kind: preset.kind.clone().unwrap_or_else(|| "tms".to_owned()),
        url: preset.url.clone(),
        attribution: preset.attribution.clone(),
        attribution_url: None,
        permission_ref: None,
        country_codes: Vec::new(),
        lang: None,
        categories: vec!["map".to_owned()],
        icon: None,
        bounds: None,
        coverage: Coverage::default(),
        subdomains: Vec::new(),
        // ROSM's own fallback services are always enabled; the JOSM
        // catalogue's `default` flag only governs its entries.
        default: true,
        best: false,
        min_zoom: None,
        max_zoom: None,
    }
}

/// The feature list of a GeoJSON `FeatureCollection` (or a legacy maps array).
fn features_of(value: &serde_json::Value) -> Result<&[serde_json::Value], String> {
    match value {
        serde_json::Value::Array(items) => Ok(items),
        serde_json::Value::Object(object) => {
            for key in ["features", "maps", "data", "entries"] {
                if let Some(items) = object.get(key).and_then(serde_json::Value::as_array) {
                    return Ok(items);
                }
            }
            Err("The imagery catalogue has no features list".to_owned())
        }
        _ => Err("The imagery catalogue is not a feature collection".to_owned()),
    }
}

/// Reads one GeoJSON feature (or one legacy map object). `None` means
/// malformed: a missing/empty name or URL or a field of the wrong type.
fn parse_entry(value: &serde_json::Value) -> Option<Entry> {
    let object = value.as_object()?;
    // GeoJSON keeps the provider fields under `properties`; the legacy maps
    // array had them at the top level.
    let properties = object
        .get("properties")
        .and_then(serde_json::Value::as_object)
        .unwrap_or(object);
    let text = |key: &str| {
        properties
            .get(key)
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_owned)
    };
    let name = text("name")?;
    let url = text("url")?;
    let id = text("id").unwrap_or_else(|| name.to_ascii_lowercase().replace(' ', "-"));
    let kind = text("type").unwrap_or_default();
    // GeoJSON attribution is an object with text/url; the legacy XML-derived
    // shape was a plain string plus attribution-url.
    let (attribution, attribution_url) = match properties.get("attribution") {
        Some(serde_json::Value::Object(attribution)) => (
            attribution
                .get("text")
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|text| !text.is_empty())
                .map(str::to_owned),
            attribution
                .get("url")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
                .or_else(|| text("attribution-url")),
        ),
        Some(serde_json::Value::String(attribution)) if !attribution.trim().is_empty() => {
            (Some(attribution.trim().to_owned()), text("attribution-url"))
        }
        _ => (
            text("attribution").or_else(|| text("attribution-text")),
            text("attribution-url"),
        ),
    };
    let mut categories = string_list(properties.get("categories"));
    if categories.is_empty() {
        categories = string_list(properties.get("category"));
    }
    let coverage = match object.get("geometry").map(geometry_coverage) {
        None | Some(Ok(None)) => Coverage::default(),
        Some(Ok(Some(coverage))) => coverage,
        // A broken geometry skips the provider (counted as malformed) instead
        // of dropping the whole catalogue.
        Some(Err(_)) => return None,
    };
    let bounds = coverage.bounds();
    Some(Entry {
        id,
        name,
        kind,
        url: url.clone(),
        attribution,
        attribution_url,
        permission_ref: text("permission-ref").or_else(|| text("permission_ref")),
        country_codes: string_list(
            properties
                .get("country-code")
                .or_else(|| properties.get("country_code")),
        )
        .into_iter()
        .flat_map(|code| {
            code.split([',', ';'])
                .map(|part| part.trim().to_ascii_uppercase())
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
        })
        .collect(),
        lang: text("lang"),
        categories,
        icon: text("icon"),
        bounds,
        coverage,
        subdomains: josm_subdomains(&url),
        default: flag(properties.get("default")),
        best: flag(properties.get("best")),
        min_zoom: zoom_value(properties.get("min_zoom")),
        max_zoom: zoom_value(properties.get("max_zoom")),
    })
}

/// A zoom limit as JOSM writes it: a JSON number, a numeric string, or absent.
fn zoom_value(value: Option<&serde_json::Value>) -> Option<u32> {
    let value = value?;
    let number = value
        .as_u64()
        .or_else(|| value.as_f64().map(|number| number as u64))
        .or_else(|| value.as_str().and_then(|text| text.trim().parse().ok()))?;
    Some(number.min(u32::MAX as u64) as u32)
}

/// The coverage of a GeoJSON geometry: `None` when the feature has no geometry
/// (worldwide), an error when it is present but not a usable Polygon or
/// MultiPolygon.
fn geometry_coverage(geometry: &serde_json::Value) -> Result<Option<Coverage>, String> {
    if geometry.is_null() {
        return Ok(None);
    }
    let kind = geometry
        .get("type")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "the geometry has no type".to_owned())?;
    let coordinates = geometry
        .get("coordinates")
        .ok_or_else(|| "the geometry has no coordinates".to_owned())?;
    let polygons = match kind {
        "Polygon" => vec![parse_polygon(coordinates)?],
        "MultiPolygon" => {
            let items = coordinates
                .as_array()
                .ok_or_else(|| "the MultiPolygon coordinates are not an array".to_owned())?;
            let mut polygons = Vec::with_capacity(items.len());
            for item in items {
                polygons.push(parse_polygon(item)?);
            }
            if polygons.is_empty() {
                return Ok(None);
            }
            polygons
        }
        other => return Err(format!("the geometry type {other:?} is not a polygon")),
    };
    Ok(Some(Coverage { polygons }))
}

fn parse_polygon(value: &serde_json::Value) -> Result<Polygon, String> {
    let rings = value
        .as_array()
        .ok_or_else(|| "the Polygon coordinates are not an array".to_owned())?;
    let mut polygon = Vec::with_capacity(rings.len());
    for ring in rings {
        let positions = ring
            .as_array()
            .ok_or_else(|| "a polygon ring is not an array".to_owned())?;
        let mut parsed = Vec::with_capacity(positions.len());
        for position in positions {
            let pair = position
                .as_array()
                .ok_or_else(|| "a position is not an array".to_owned())?;
            let lon = pair
                .first()
                .and_then(serde_json::Value::as_f64)
                .ok_or_else(|| "a position has no longitude".to_owned())?;
            let lat = pair
                .get(1)
                .and_then(serde_json::Value::as_f64)
                .ok_or_else(|| "a position has no latitude".to_owned())?;
            if !lon.is_finite() || !lat.is_finite() {
                return Err("a position is not finite".to_owned());
            }
            parsed.push((lon, lat));
        }
        if parsed.len() < 3 {
            return Err("a polygon ring has fewer than 3 positions".to_owned());
        }
        polygon.push(parsed);
    }
    if polygon.is_empty() {
        return Err("a polygon has no rings".to_owned());
    }
    Ok(polygon)
}


/// A JSON array of strings, or one string (JOSM writes both shapes).
fn string_list(value: Option<&serde_json::Value>) -> Vec<String> {
    match value {
        Some(serde_json::Value::Array(items)) => items
            .iter()
            .filter_map(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|item| !item.is_empty())
            .map(str::to_owned)
            .collect(),
        Some(serde_json::Value::String(text)) => {
            let text = text.trim();
            if text.is_empty() {
                Vec::new()
            } else {
                vec![text.to_owned()]
            }
        }
        _ => Vec::new(),
    }
}

fn flag(value: Option<&serde_json::Value>) -> bool {
    match value {
        Some(serde_json::Value::Bool(flag)) => *flag,
        Some(serde_json::Value::String(text)) => text.eq_ignore_ascii_case("true"),
        _ => false,
    }
}

/// A cache file: the server body kept verbatim plus when and how it was fetched.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CatalogueCache {
    pub fetched_at: u64,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    pub body: String,
}

impl CatalogueCache {
    pub fn to_json(&self) -> String {
        let mut object = serde_json::Map::new();
        object.insert("fetched_at".to_owned(), self.fetched_at.into());
        if let Some(etag) = &self.etag {
            object.insert("etag".to_owned(), etag.clone().into());
        }
        if let Some(last_modified) = &self.last_modified {
            object.insert("last_modified".to_owned(), last_modified.clone().into());
        }
        object.insert("body".to_owned(), self.body.clone().into());
        serde_json::Value::Object(object).to_string()
    }

    pub fn from_json(text: &str) -> Result<Self, String> {
        let value: serde_json::Value =
            serde_json::from_str(text).map_err(|error| format!("Not JSON: {error}"))?;
        let object = value
            .as_object()
            .ok_or_else(|| "The imagery cache is not an object".to_owned())?;
        let fetched_at = object
            .get("fetched_at")
            .and_then(serde_json::Value::as_u64)
            .ok_or_else(|| "The imagery cache has no fetch time".to_owned())?;
        let body = object
            .get("body")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| "The imagery cache has no body".to_owned())?;
        Ok(Self {
            fetched_at,
            etag: object
                .get("etag")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned),
            last_modified: object
                .get("last_modified")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned),
            body: body.to_owned(),
        })
    }

    /// The parsed catalogue this cache holds.
    pub fn catalogue(&self) -> Result<Catalogue, String> {
        Catalogue::from_body(
            &self.body,
            Some(self.fetched_at),
            self.etag.clone(),
            self.last_modified.clone(),
        )
    }
}

/// `<config>/rosm/imagery-catalogue.json`.
pub fn default_cache_path() -> Option<PathBuf> {
    crate::settings::config_dir().map(|dir| dir.join("rosm").join(CACHE_FILE_NAME))
}

/// Reads the cache, if the file exists.
pub fn load_cache(path: &Path) -> Result<Option<CatalogueCache>, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => CatalogueCache::from_json(&text)
            .map(Some)
            .map_err(|error| format!("{}: {error}", path.display())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("Could not read {}: {error}", path.display())),
    }
}

/// Writes the cache through the same private atomic writer as the settings.
pub fn save_cache(path: &Path, cache: &CatalogueCache) -> Result<(), String> {
    crate::settings::write_private_atomic(path, &cache.to_json())
}

/// One catalogue fetch: the body and the validators the server sent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FetchResult {
    pub body: String,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
}

/// Downloads the catalogue. Only the UI's background thread calls this.
pub fn fetch_catalogue(url: &str) -> Result<FetchResult, String> {
    let fetched = rosm_core::api::http_get_with_validators(url, MAX_CATALOGUE_BYTES)?;
    let body = String::from_utf8(fetched.body)
        .map_err(|error| format!("The catalogue is not UTF-8: {error}"))?;
    Ok(FetchResult {
        body,
        etag: fetched.etag,
        last_modified: fetched.last_modified,
    })
}

/// Unix seconds now, saturating at 0 for clocks before the epoch.
pub fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0)
}

/// "3 days ago" style text for a cache age in seconds.
pub fn age_text(seconds: u64) -> String {
    if seconds < 60 {
        "just now".to_owned()
    } else if seconds < 3600 {
        format!("{} min ago", seconds / 60)
    } else if seconds < 86_400 {
        format!("{} h ago", seconds / 3600)
    } else {
        format!("{} d ago", seconds / 86_400)
    }
}

/// A Unix timestamp as `YYYY-MM-DD hh:mm:ss UTC` (no date library needed).
pub fn format_unix_utc(seconds: u64) -> String {
    let days = (seconds / 86_400) as i64;
    let rest = seconds % 86_400;
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02} UTC",
        rest / 3600,
        (rest % 3600) / 60,
        rest % 60
    )
}

/// Howard Hinnant's `civil_from_days`: the date for days since 1970-01-01.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (year + i64::from(month <= 2), month, day)
}

/// The catalogue plus the UI state around it (background fetch, dialogs).
pub struct CatalogueState {
    pub catalogue: Catalogue,
    /// Where the cache lives; `None` in tests and when there is no config dir.
    pub cache_path: Option<PathBuf>,
    pub fetching: bool,
    /// True while a cached copy is being read and parsed in the background.
    pub loading: bool,
    /// The last fetch or cache message for the dialog.
    pub message: Option<String>,
    pub error: Option<String>,
    /// The "imagery list source" dialog.
    pub source_dialog: bool,
    /// The provider picker.
    pub picker_open: bool,
    /// The picker's search text and selected category filter.
    pub picker_query: String,
    pub picker_category: Option<String>,
    /// The view centre the suggestions were computed for.
    pub picker_center: Option<(f64, f64)>,
    /// The downloaded extent the suggestions were computed for.
    pub picker_extent: Vec<GeoRect>,
    /// The tile zoom the suggestions were computed for.
    pub picker_zoom: Option<u32>,
    pub picker_suggested: Vec<usize>,
    /// The country code (and its display name) at the picker centre.
    pub picker_country: Option<String>,
    /// "Show all providers anyway": the picker's coverage override. Not
    /// persisted: it is off again on the next open.
    pub picker_show_all: bool,
    /// Scroll the provider list to its end on the next frame (screenshot
    /// hook for the "every provider, at the end" layout case).
    pub picker_scroll_end: bool,
    receiver: Option<(
        CatalogueJob,
        Receiver<Result<Option<CatalogueUpdate>, String>>,
    )>,
}

/// Which background catalogue job is running.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CatalogueJob {
    Fetch,
    LoadCache,
}

/// A parsed catalogue ready to install (and, for a fetch, to cache).
struct CatalogueUpdate {
    catalogue: Catalogue,
    cache: Option<CatalogueCache>,
}

impl CatalogueUpdate {
    /// Parses a fetched body. Runs on the background thread, never the UI one.
    fn from_fetch(fetched: FetchResult) -> Result<Self, String> {
        let fetched_at = unix_now();
        let catalogue = Catalogue::from_body(
            &fetched.body,
            Some(fetched_at),
            fetched.etag.clone(),
            fetched.last_modified.clone(),
        )?;
        Ok(Self {
            catalogue,
            cache: Some(CatalogueCache {
                fetched_at,
                etag: fetched.etag,
                last_modified: fetched.last_modified,
                body: fetched.body,
            }),
        })
    }

    /// Parses a cache file. Also runs off the UI thread at startup.
    fn from_cache(cache: CatalogueCache) -> Result<Self, String> {
        Ok(Self {
            catalogue: cache.catalogue()?,
            cache: None,
        })
    }
}

impl Default for CatalogueState {
    fn default() -> Self {
        Self {
            catalogue: Catalogue::builtin_fallback(),
            cache_path: None,
            fetching: false,
            loading: false,
            message: None,
            error: None,
            source_dialog: false,
            picker_open: false,
            picker_query: String::new(),
            picker_category: None,
            picker_center: None,
            picker_extent: Vec::new(),
            picker_zoom: None,
            picker_suggested: Vec::new(),
            picker_country: None,
            picker_show_all: false,
            picker_scroll_end: false,
            receiver: None,
        }
    }
}

impl CatalogueState {
    /// Loads the cache at `path` synchronously, or keeps the built-in
    /// fallback when it is missing or broken. Returns whether a cached
    /// catalogue was used. The app uses [`Self::start_cache_load`] instead so
    /// the parse never blocks a frame.
    pub fn load_cache(&mut self, path: &Path) -> bool {
        self.cache_path = Some(path.to_path_buf());
        match load_cache(path) {
            Ok(Some(cache)) => match cache.catalogue() {
                Ok(catalogue) => {
                    self.catalogue = catalogue;
                    self.error = None;
                    true
                }
                Err(error) => {
                    self.error = Some(format!(
                        "The imagery cache {} is corrupt: {error}",
                        path.display()
                    ));
                    self.catalogue = Catalogue::builtin_fallback();
                    false
                }
            },
            Ok(None) => {
                self.catalogue = Catalogue::builtin_fallback();
                false
            }
            Err(error) => {
                self.error = Some(format!(
                    "The imagery cache {} is corrupt: {error}",
                    path.display()
                ));
                self.catalogue = Catalogue::builtin_fallback();
                false
            }
        }
    }

    /// Reads and parses the cache on a background thread. The UI keeps the
    /// built-in providers until [`Self::poll`] installs the result.
    pub fn start_cache_load(&mut self, path: &Path) -> bool {
        if self.receiver.is_some() {
            return false;
        }
        self.cache_path = Some(path.to_path_buf());
        let path = path.to_path_buf();
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let result = load_cache(&path).and_then(|cache| match cache {
                Some(cache) => CatalogueUpdate::from_cache(cache).map(Some),
                None => Ok(None),
            });
            let _ = sender.send(result);
        });
        self.receiver = Some((CatalogueJob::LoadCache, receiver));
        self.loading = true;
        self.error = None;
        true
    }

    /// Starts the background fetch when one is not already running. The UI
    /// polls [`Self::poll`] every frame, so startup never waits for the
    /// network, and the 9 MB parse happens on the same thread.
    pub fn start_fetch(&mut self) -> bool {
        if self.receiver.is_some() {
            return false;
        }
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let result = fetch_catalogue(CATALOGUE_URL)
                .and_then(CatalogueUpdate::from_fetch)
                .map(Some);
            let _ = sender.send(result);
        });
        self.receiver = Some((CatalogueJob::Fetch, receiver));
        self.fetching = true;
        self.error = None;
        self.message = Some("Updating the imagery list…".to_owned());
        true
    }

    /// Applies a finished fetch or cache load. Returns whether the catalogue
    /// changed. A failed job leaves the current (or cached) list untouched.
    pub fn poll(&mut self) -> bool {
        let Some((job, receiver)) = &self.receiver else {
            return false;
        };
        let result = match receiver.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return false,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.receiver = None;
                self.fetching = false;
                self.loading = false;
                self.error = Some("The imagery list update stopped".to_owned());
                return false;
            }
        };
        let job = *job;
        self.receiver = None;
        self.fetching = false;
        self.loading = false;
        match result {
            Ok(Some(update)) => {
                self.catalogue = update.catalogue;
                self.error = None;
                match update.cache {
                    Some(cache) => {
                        self.message = Some("Imagery list updated".to_owned());
                        // The cache is written only after a successful parse,
                        // and atomically, so a failed fetch cannot destroy the
                        // previous good copy.
                        if let Some(path) = &self.cache_path
                            && let Err(error) = save_cache(path, &cache)
                        {
                            self.error = Some(error);
                        }
                    }
                    None => {
                        self.message = Some("Imagery list loaded from the cache".to_owned());
                    }
                }
                true
            }
            Ok(None) => {
                self.error = None;
                self.message =
                    Some("No cached imagery list: using the built-in providers".to_owned());
                false
            }
            Err(error) => {
                self.error = Some(match job {
                    CatalogueJob::Fetch => {
                        format!("Could not update the imagery list: {error}")
                    }
                    CatalogueJob::LoadCache => {
                        format!("The cached imagery list is unusable: {error}")
                    }
                });
                self.message = None;
                false
            }
        }
    }

    /// Installs a catalogue body as if it had just been fetched (screenshot
    /// scripts and tests; no network).
    pub fn install_body(&mut self, body: &str, fetched_at: u64) -> Result<(), String> {
        self.catalogue = Catalogue::from_body(body, Some(fetched_at), None, None)?;
        self.message = Some("Imagery list loaded".to_owned());
        self.error = None;
        Ok(())
    }

    /// Resets to the built-in list, as if the cache were absent (the offline
    /// fallback).
    pub fn use_fallback(&mut self) {
        self.catalogue = Catalogue::builtin_fallback();
        self.message = None;
        self.error = None;
    }

    /// Writes the loaded catalogue to the cache as if it had been fetched
    /// `age` seconds ago (a screenshot hook: no network, and the caller
    /// points the config directory at a scratch place).
    pub fn write_cache_with_age(&mut self, age: u64) -> Result<(), String> {
        let path = self
            .cache_path
            .clone()
            .or_else(default_cache_path)
            .ok_or_else(|| "No cache path: set the config directory first".to_owned())?;
        let body = self
            .catalogue
            .body
            .clone()
            .ok_or_else(|| "No catalogue body: load the JOSM index first".to_owned())?;
        let fetched_at = unix_now().saturating_sub(age);
        let cache = CatalogueCache {
            fetched_at,
            etag: Some("\"demo-catalogue\"".to_owned()),
            last_modified: None,
            body,
        };
        save_cache(&path, &cache)?;
        self.cache_path = Some(path);
        self.catalogue.fetched_at = Some(fetched_at);
        self.catalogue.etag = cache.etag;
        self.message = Some("Imagery cache written".to_owned());
        Ok(())
    }

    /// A label for "Update imagery list": the cache age rides along.
    pub fn update_label(&self) -> String {
        let age = self.catalogue.age_label(unix_now());
        if self.catalogue.fallback {
            "Update imagery list (no cached list)".to_owned()
        } else {
            format!("Update imagery list (cached {age})")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = include_str!("../fixtures/imagery-catalogue.json");

    fn fixture_catalogue() -> Catalogue {
        Catalogue::from_body(FIXTURE, Some(1_700_000_000), None, None).unwrap()
    }

    #[test]
    fn zoom_limits_are_parsed_and_checked() {
        let catalogue = fixture_catalogue();
        let brandenburg = catalogue
            .entries
            .iter()
            .find(|entry| entry.id == "Brandenburg-DOP20c")
            .unwrap();
        assert_eq!(brandenburg.min_zoom, Some(8));
        assert_eq!(brandenburg.max_zoom, Some(20));
        assert_eq!(brandenburg.zoom_range().as_deref(), Some("8-20"));
        assert!(!brandenburg.available_at_zoom(7));
        assert!(brandenburg.available_at_zoom(8));
        assert!(brandenburg.available_at_zoom(20));
        assert!(!brandenburg.available_at_zoom(21));
        assert!(brandenburg.zoom_availability(7).unwrap_err().contains("zoom 8"));
        assert!(brandenburg.zoom_availability(21).unwrap_err().contains("zoom 20"));
        // A provider that names only one end gets an open range.
        let standard = catalogue
            .entries
            .iter()
            .find(|entry| entry.id == "standard")
            .unwrap();
        assert_eq!(standard.min_zoom, None);
        assert_eq!(standard.zoom_range().as_deref(), Some("-19"));
        // No limits at all is no range label and always available.
        let no_limits = Entry {
            min_zoom: None,
            max_zoom: None,
            ..catalogue.entries[0].clone()
        };
        assert_eq!(no_limits.zoom_range(), None);
        assert!(no_limits.available_at_zoom(0));
        assert!(no_limits.available_at_zoom(30));
        assert!(brandenburg.short_meta().contains("z8-20"));
        // Numeric strings are accepted like numbers.
        let string_body = r#"{"type":"FeatureCollection","features":[
            {"type":"Feature","properties":{"id":"s","name":"S","type":"tms",
             "url":"https://s.test/{z}/{x}/{y}.png","min_zoom":"4","max_zoom":9.0}}
        ]}"#;
        let parsed = Catalogue::from_body(string_body, None, None, None).unwrap();
        assert_eq!(parsed.entries[0].min_zoom, Some(4));
        assert_eq!(parsed.entries[0].max_zoom, Some(9));
    }

    #[test]
    fn the_real_geojson_extract_parses() {
        // The fixture is a FeatureCollection, the shape the server sends,
        // not the flat array the first parser was written against.
        let raw: serde_json::Value = serde_json::from_str(FIXTURE).unwrap();
        assert_eq!(raw["type"], "FeatureCollection");
        assert!(raw["features"].is_array());

        let catalogue = fixture_catalogue();
        assert_eq!(catalogue.malformed, 0);
        assert_eq!(catalogue.entries.len(), 13);
        assert!(!catalogue.fallback);

        let brandenburg = catalogue
            .entries
            .iter()
            .find(|entry| entry.id == "Brandenburg-DOP20c")
            .unwrap();
        assert_eq!(brandenburg.kind, "wms");
        assert_eq!(brandenburg.country_codes, vec!["DE"]);
        assert_eq!(brandenburg.categories, vec!["photo"]);
        assert_eq!(
            brandenburg.attribution.as_deref(),
            Some("GeoBasis-DE/LGB 2024 / Digitale farbige Orthophotos aktuell")
        );
        assert_eq!(
            brandenburg.attribution_url.as_deref(),
            None,
            "the real attribution object only has terms-of-use-url"
        );
        // The GeoJSON properties have no permission-ref or lang keys; they
        // stay empty instead of being invented.
        assert!(brandenburg.permission_ref.is_none());
        assert!(brandenburg.lang.is_none());
        assert!(brandenburg.bounds.is_some());

        let basemap = catalogue
            .entries
            .iter()
            .find(|entry| entry.id == "basemap.at")
            .unwrap();
        assert_eq!(basemap.attribution.as_deref(), Some("basemap.at"));
        assert_eq!(basemap.attribution_url.as_deref(), Some("https://basemap.at/"));

        let standard = catalogue
            .entries
            .iter()
            .find(|entry| entry.id == "standard")
            .unwrap();
        assert!(standard.default);
        assert!(standard.is_global());
        assert!(standard.bounds.is_none());
        assert!(catalogue.entries.iter().any(|entry| entry.best));
    }

    #[test]
    fn categories_group_the_entries() {
        let catalogue = fixture_catalogue();
        let groups = group_by_category(&catalogue.entries);
        let ids: Vec<&str> = groups.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(
            ids,
            vec![
                "historicphoto",
                "map",
                "osmbasedmap",
                "other",
                "photo"
            ]
        );
        let photo = groups.iter().find(|(id, _)| id == "photo").unwrap();
        assert_eq!(photo.1.len(), 6);
        assert_eq!(category_label("photo"), "Photo");
        assert_eq!(category_label("historicphoto"), "Historicphoto");
        assert_eq!(category_label("somethingNew"), "SomethingNew");
        assert_eq!(category_ids(&catalogue.entries).len(), 5);
    }

    #[test]
    fn country_codes_filter_providers() {
        let catalogue = fixture_catalogue();
        let matching: Vec<&str> = catalogue
            .entries
            .iter()
            .filter(|entry| entry.matches_country("de"))
            .map(|entry| entry.name.as_str())
            .collect();
        assert_eq!(matching, vec!["Brandenburg GeoBasis-DE/LGB (2025): DOP20c"]);
        for (country, id) in [("AT", "basemap.at"), ("CH", "Aargau-AGIS-2014"), ("IT", "Lombardia-Italy-CTR")] {
            assert!(
                catalogue
                    .entries
                    .iter()
                    .any(|entry| entry.id == id && entry.matches_country(country)),
                "{id} should match {country}"
            );
        }
        let standard = catalogue
            .entries
            .iter()
            .find(|entry| entry.id == "standard")
            .unwrap();
        assert!(!standard.matches_country("DE"));
        assert!(standard.is_global());
    }

    #[test]
    fn an_unsupported_type_stays_listed_but_disabled() {
        let catalogue = fixture_catalogue();
        let bing = catalogue
            .entries
            .iter()
            .find(|entry| entry.id == "Bing")
            .unwrap();
        let reason = bing.availability().unwrap_err();
        assert!(reason.contains("bing"), "{reason}");
        assert!(!bing.is_suggested(Some("DE"), Some((52.52, 13.405))));
        let wmts = catalogue
            .entries
            .iter()
            .find(|entry| entry.kind == "wmts")
            .unwrap();
        assert!(wmts.availability().unwrap_err().contains("wmts"));
        assert_eq!(catalogue.unknown_type_count(), 2);
        let standard = catalogue
            .entries
            .iter()
            .find(|entry| entry.id == "standard")
            .unwrap();
        assert!(standard.availability().is_ok());
    }

    #[test]
    fn josm_placeholders_are_normalised() {
        assert_eq!(
            normalize_josm_url("https://{switch:a,b,c}.tiles.test/{zoom}/{x}/{y}.png"),
            "https://{s}.tiles.test/{z}/{x}/{y}.png"
        );
        assert_eq!(josm_subdomains("https://{switch:a,b,c}.tiles.test/{z}"), ["a", "b", "c"]);
        assert!(josm_subdomains("https://tiles.test/{z}").is_empty());
        let catalogue = fixture_catalogue();
        let agri = catalogue
            .entries
            .iter()
            .find(|entry| entry.id == "AGRI-black_and_white-2.5m")
            .unwrap();
        assert_eq!(agri.subdomains, ["a", "b", "c"]);
        assert!(agri.rosm_url().contains("{s}."));
        assert!(agri.availability().is_ok());
        // Inverted TMS rows and ArcGIS `{wkid}` are supported by the engine.
        let inverted = catalogue
            .entries
            .iter()
            .find(|entry| entry.id.starts_with("osmim-imagicode"))
            .unwrap();
        assert!(inverted.rosm_url().contains("{-y}"));
        assert!(inverted.availability().is_ok());
        let wkid = catalogue
            .entries
            .iter()
            .find(|entry| entry.id == "LPI_NSW_LandParcelLot")
            .unwrap();
        assert!(wkid.url.contains("{wkid}"));
        assert!(wkid.availability().is_ok());
    }

    #[test]
    fn suggestions_put_the_local_provider_first_then_global_ones() {
        let catalogue = fixture_catalogue();
        let berlin = (52.52, 13.405);
        let names = |country: Option<&str>, center: Option<(f64, f64)>| -> Vec<String> {
            suggestions(&catalogue.entries, country, center, &[], true)
                .into_iter()
                .map(|index| catalogue.entries[index].name.clone())
                .collect()
        };
        let de = names(Some("DE"), Some(berlin));
        assert_eq!(de[0], "Brandenburg GeoBasis-DE/LGB (2025): DOP20c");
        assert!(de.contains(&"OpenStreetMap Carto (Standard)".to_owned()));
        assert!(de.contains(&"Esri World Imagery".to_owned()));
        assert!(de.contains(&"City of Melbourne May 2020".to_owned()));
        assert!(!de.contains(&"Lombardia - Italy (CTR)".to_owned()));
        assert!(!de.contains(&"Bing aerial imagery".to_owned()));
        // The Finnish snowmobile overlay has bounds, so it is not suggested
        // for Berlin; at open sea only the worldwide defaults/best remain.
        assert!(!de.contains(&"Nordic snowmobile overlay".to_owned()));
        let sea = names(None, Some((0.0, -30.0)));
        assert_eq!(
            sea,
            vec![
                "City of Melbourne May 2020",
                "Esri World Imagery",
                "OpenStreetMap Carto (Standard)"
            ]
        );
        assert!(has_country_match(&catalogue.entries, Some("DE")));
        assert!(!has_country_match(&catalogue.entries, Some("FR")));
        assert!(!has_country_match(&catalogue.entries, None));
    }

    #[test]
    fn a_legacy_maps_array_is_still_read() {
        let legacy = r#"[{"id":"old","name":"Old","type":"tms",
            "url":"https://tiles.test/{z}/{x}/{y}.png","country-code":"DE",
            "categories":["map"]}]"#;
        let catalogue = Catalogue::from_body(legacy, None, None, None).unwrap();
        assert_eq!(catalogue.entries.len(), 1);
        assert_eq!(catalogue.entries[0].country_codes, ["DE"]);
        assert_eq!(catalogue.entries[0].categories, ["map"]);
    }

    #[test]
    fn malformed_features_are_counted_and_skipped() {
        let body = r#"{"type":"FeatureCollection","features":[
            {"type":"Feature","properties":{"id":"ok","name":"Ok","type":"tms",
             "url":"https://t.test/{z}/{x}/{y}.png"}},
            {"type":"Feature","properties":{"id":"no-url","name":"No URL","type":"tms"}},
            {"type":"Feature","properties":{"id":"bad-url","name":"Bad URL","type":"tms","url":42}},
            {"type":"Feature","properties":"not an object"}
        ]}"#;
        let catalogue = Catalogue::from_body(body, None, None, None).unwrap();
        assert_eq!(catalogue.entries.len(), 1);
        assert_eq!(catalogue.malformed, 3);
    }

    #[test]
    fn the_parse_budget_is_enforced() {
        let error = Catalogue::from_body_with_budget(
            FIXTURE,
            None,
            None,
            None,
            std::time::Duration::ZERO,
        )
        .unwrap_err();
        assert!(error.contains("took longer"), "{error}");
    }

    #[test]
    fn an_unfillable_url_placeholder_is_a_reason_not_a_layer() {
        let body = r#"[{"id":"key","name":"Needs a key","type":"tms",
            "url":"https://t.test/{z}/{x}/{y}.png?key={apikey}"}]"#;
        let catalogue = Catalogue::from_body(body, None, None, None).unwrap();
        assert_eq!(
            catalogue.entries[0].availability().unwrap_err(),
            "This provider needs an API key"
        );
    }

    #[test]
    fn the_cache_round_trips_the_body_time_and_validators() {
        let dir = std::env::temp_dir().join(format!(
            "rosm-imagery-cache-{}-{}",
            std::process::id(),
            std::thread::current().name().unwrap_or("test").replace(' ', "-")
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(CACHE_FILE_NAME);
        let cache = CatalogueCache {
            fetched_at: 1_700_000_123,
            etag: Some("\"abc\"".to_owned()),
            last_modified: Some("Wed, 21 Oct 2015 07:28:00 GMT".to_owned()),
            body: FIXTURE.to_owned(),
        };
        save_cache(&path, &cache).unwrap();
        let loaded = load_cache(&path).unwrap().unwrap();
        assert_eq!(loaded, cache);
        assert_eq!(loaded.catalogue().unwrap().entries.len(), 13);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_failed_fetch_or_parse_leaves_the_cached_copy_alone() {
        let dir = std::env::temp_dir().join(format!("rosm-imagery-keep-cache-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(CACHE_FILE_NAME);
        let cache = CatalogueCache {
            fetched_at: 1_700_000_123,
            etag: None,
            last_modified: None,
            body: FIXTURE.to_owned(),
        };
        save_cache(&path, &cache).unwrap();
        let before = std::fs::read_to_string(&path).unwrap();

        // A corrupt body never becomes a cache write.
        let parsed = CatalogueUpdate::from_fetch(FetchResult {
            body: "not json".to_owned(),
            etag: None,
            last_modified: None,
        });
        assert!(parsed.is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);

        // A fetch that failed in the background only sets the error.
        let mut state = CatalogueState::default();
        state.cache_path = Some(path.clone());
        let (sender, receiver) = mpsc::channel();
        state.receiver = Some((CatalogueJob::Fetch, receiver));
        sender.send(Err("network down".to_owned())).unwrap();
        assert!(!state.poll());
        assert!(state.error.as_deref().unwrap().contains("network down"));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_background_cache_load_installs_the_catalogue() {
        let dir = std::env::temp_dir().join(format!("rosm-imagery-bg-load-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(CACHE_FILE_NAME);
        save_cache(
            &path,
            &CatalogueCache {
                fetched_at: 1_700_000_123,
                etag: None,
                last_modified: None,
                body: FIXTURE.to_owned(),
            },
        )
        .unwrap();
        let mut state = CatalogueState::default();
        assert!(state.start_cache_load(&path));
        assert!(state.loading);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while state.loading && std::time::Instant::now() < deadline {
            if state.poll() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(!state.loading, "the background load did not finish");
        assert!(!state.catalogue.fallback);
        assert_eq!(state.catalogue.entries.len(), 13);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_cached_catalogue_wins_offline_over_the_builtin_fallback() {
        let dir = std::env::temp_dir().join(format!("rosm-imagery-cache-wins-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(CACHE_FILE_NAME);
        let cache = CatalogueCache {
            fetched_at: 1_700_000_123,
            etag: None,
            last_modified: None,
            body: FIXTURE.to_owned(),
        };
        save_cache(&path, &cache).unwrap();
        let mut state = CatalogueState::default();
        assert!(state.load_cache(&path));
        assert!(!state.catalogue.fallback);
        assert_eq!(state.catalogue.entries.len(), 13);
        // Rename the cache away: the next start falls back to the built-ins.
        std::fs::rename(&path, dir.join("away.json")).unwrap();
        let mut offline = CatalogueState::default();
        assert!(!offline.load_cache(&path));
        assert!(offline.catalogue.fallback);
        assert!(!offline.catalogue.entries.is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_broken_cache_is_reported_and_falls_back() {
        let dir = std::env::temp_dir().join(format!("rosm-imagery-cache-broken-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(CACHE_FILE_NAME);
        std::fs::write(&path, "not json").unwrap();
        let mut state = CatalogueState::default();
        assert!(!state.load_cache(&path));
        assert!(state.catalogue.fallback);
        assert!(state.error.as_deref().unwrap().contains("corrupt"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn age_text_is_short_and_readable() {
        assert_eq!(age_text(30), "just now");
        assert_eq!(age_text(120), "2 min ago");
        assert_eq!(age_text(7200), "2 h ago");
        assert_eq!(age_text(2 * 86_400), "2 d ago");
        let catalogue = fixture_catalogue();
        assert_eq!(catalogue.age_label(1_700_000_060), "1 min ago");
        assert_eq!(
            Catalogue::builtin_fallback().age_label(1_700_000_060),
            "never fetched"
        );
    }

    #[test]
    fn a_catalogue_can_be_written_to_the_cache_with_an_age() {
        let dir = std::env::temp_dir().join(format!("rosm-imagery-cache-age-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(CACHE_FILE_NAME);
        let mut state = CatalogueState::default();
        state.cache_path = Some(path.clone());
        state.install_body(FIXTURE, 1_700_000_000).unwrap();
        state.write_cache_with_age(2 * 86_400).unwrap();
        let cache = load_cache(&path).unwrap().unwrap();
        assert_eq!(cache.body, FIXTURE);
        assert!(unix_now().saturating_sub(cache.fetched_at) >= 2 * 86_400);
        assert_eq!(cache.etag.as_deref(), Some("\"demo-catalogue\""));
        assert_eq!(state.catalogue.fetched_at, Some(cache.fetched_at));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn unix_times_format_as_utc_dates() {
        assert_eq!(format_unix_utc(0), "1970-01-01 00:00:00 UTC");
        assert_eq!(format_unix_utc(1_700_000_000), "2023-11-14 22:13:20 UTC");
        assert_eq!(format_unix_utc(951_782_400), "2000-02-29 00:00:00 UTC");
    }

    /// A local polygon, a worldwide provider, a MultiPolygon and a triangle
    /// whose bbox overlaps a rectangle its area does not.
    const COVERAGE_FIXTURE: &str = r#"{"type":"FeatureCollection","features":[
      {"type":"Feature","properties":{"id":"local","name":"Local","type":"tms","url":"https://local.test/{z}/{x}/{y}.png","country_code":"DE","category":"photo"},
       "geometry":{"type":"Polygon","coordinates":[[[10.0,40.0],[20.0,40.0],[20.0,50.0],[10.0,50.0],[10.0,40.0]]]}},
      {"type":"Feature","properties":{"id":"global","name":"Global","type":"tms","url":"https://global.test/{z}/{x}/{y}.png","category":"map"},
       "geometry":null},
      {"type":"Feature","properties":{"id":"multi","name":"Multi","type":"tms","url":"https://multi.test/{z}/{x}/{y}.png","category":"photo"},
       "geometry":{"type":"MultiPolygon","coordinates":[
         [[[0.0,0.0],[1.0,0.0],[1.0,1.0],[0.0,1.0],[0.0,0.0]]],
         [[[30.0,30.0],[31.0,30.0],[31.0,31.0],[30.0,31.0],[30.0,30.0]]]]}},
      {"type":"Feature","properties":{"id":"triangle","name":"Triangle","type":"tms","url":"https://triangle.test/{z}/{x}/{y}.png","category":"other"},
       "geometry":{"type":"Polygon","coordinates":[[[10.0,40.0],[20.0,40.0],[10.0,50.0],[10.0,40.0]]]}}
    ]}"#;

    fn coverage_entry<'a>(catalogue: &'a Catalogue, id: &str) -> &'a Entry {
        catalogue
            .entries
            .iter()
            .find(|entry| entry.id == id)
            .unwrap_or_else(|| panic!("{id} is in the fixture"))
    }

    #[test]
    fn coverage_filters_providers_to_the_downloaded_area() {
        let catalogue = Catalogue::from_body(COVERAGE_FIXTURE, None, None, None).unwrap();
        let local = coverage_entry(&catalogue, "local");
        let global = coverage_entry(&catalogue, "global");

        let inside = [GeoRect::new(12.0, 42.0, 14.0, 44.0)];
        assert!(local.available_for(&inside, false));
        assert!(global.available_for(&inside, false));

        let outside = [GeoRect::new(0.0, 0.0, 5.0, 5.0)];
        assert!(!local.available_for(&outside, false));
        assert!(global.available_for(&outside, false));

        // Touching the polygon's edge still makes the provider relevant.
        let touching = [GeoRect::new(20.0, 45.0, 25.0, 48.0)];
        assert!(local.available_for(&touching, false));

        let overlapping = [GeoRect::new(15.0, 45.0, 25.0, 55.0)];
        assert!(local.available_for(&overlapping, false));

        // No downloaded area: only worldwide coverage.
        assert!(!local.available_for(&[], false));
        assert!(global.available_for(&[], false));

        // The override shows everything, and does not change the filter
        // itself.
        assert!(local.available_for(&[], true));
        assert!(!local.available_for(&outside, false));
        assert!(local.available_for(&outside, true));
    }

    #[test]
    fn a_shared_bounding_box_is_not_an_intersection() {
        let catalogue = Catalogue::from_body(COVERAGE_FIXTURE, None, None, None).unwrap();
        let triangle = coverage_entry(&catalogue, "triangle");
        // Inside the triangle's bbox but beyond its hypotenuse x + y = 60.
        let corner = [GeoRect::new(17.0, 47.0, 19.0, 49.0)];
        assert!(triangle.bounds.unwrap().intersects(corner[0]));
        assert!(!triangle.available_for(&corner, false));
        // A rectangle over the triangle's edge does intersect.
        assert!(triangle.available_for(&[GeoRect::new(14.0, 44.0, 16.0, 46.0)], false));
    }

    #[test]
    fn multipolygon_coverage_intersects_any_of_its_polygons() {
        let catalogue = Catalogue::from_body(COVERAGE_FIXTURE, None, None, None).unwrap();
        let multi = coverage_entry(&catalogue, "multi");
        assert!(multi.available_for(&[GeoRect::new(30.2, 30.2, 30.8, 30.8)], false));
        assert!(multi.available_for(&[GeoRect::new(0.2, 0.2, 0.8, 0.8)], false));
        assert!(!multi.available_for(&[GeoRect::new(10.0, 10.0, 11.0, 11.0)], false));
    }

    #[test]
    fn a_polygon_hole_is_not_covered() {
        let body = r#"{"type":"FeatureCollection","features":[
          {"type":"Feature","properties":{"id":"donut","name":"Donut","type":"tms","url":"https://d.test/{z}/{x}/{y}.png"},
           "geometry":{"type":"Polygon","coordinates":[
             [[0.0,0.0],[10.0,0.0],[10.0,10.0],[0.0,10.0],[0.0,0.0]],
             [[3.0,3.0],[7.0,3.0],[7.0,7.0],[3.0,7.0],[3.0,3.0]]]}}
        ]}"#;
        let catalogue = Catalogue::from_body(body, None, None, None).unwrap();
        let donut = &catalogue.entries[0];
        assert!(!donut.available_for(&[GeoRect::new(4.0, 4.0, 6.0, 6.0)], false));
        assert!(donut.available_for(&[GeoRect::new(1.0, 1.0, 2.0, 2.0)], false));
    }

    #[test]
    fn the_menu_groups_count_only_available_providers() {
        let catalogue = Catalogue::from_body(COVERAGE_FIXTURE, None, None, None).unwrap();
        let inside = [GeoRect::new(15.0, 46.0, 17.0, 48.0)];
        let groups = available_groups(&catalogue.entries, &inside, false);
        let counts: Vec<(&str, usize)> = groups
            .iter()
            .map(|(category, indices)| (category.as_str(), indices.len()))
            .collect();
        assert_eq!(counts, vec![("map", 1), ("photo", 1)]);
        assert!(groups.iter().any(|(category, _)| category == "map"));
        // No downloaded area: only the worldwide provider is left.
        let groups = available_groups(&catalogue.entries, &[], false);
        let counts: Vec<(&str, usize)> = groups
            .iter()
            .map(|(category, indices)| (category.as_str(), indices.len()))
            .collect();
        assert_eq!(counts, vec![("map", 1)]);
        // The override restores every category.
        assert_eq!(available_groups(&catalogue.entries, &[], true).len(), 3);
    }

    #[test]
    fn a_broken_geometry_skips_the_provider_but_keeps_the_catalogue() {        let body = r#"{"type":"FeatureCollection","features":[
          {"type":"Feature","properties":{"id":"ok","name":"Ok","type":"tms","url":"https://ok.test/{z}/{x}/{y}.png"}},
          {"type":"Feature","properties":{"id":"point","name":"Point","type":"tms","url":"https://p.test/{z}/{x}/{y}.png"},
           "geometry":{"type":"Point","coordinates":[1,2]}},
          {"type":"Feature","properties":{"id":"short-ring","name":"Short","type":"tms","url":"https://s.test/{z}/{x}/{y}.png"},
           "geometry":{"type":"Polygon","coordinates":[[[1,2],[3,4]]]}}
        ]}"#;
        let catalogue = Catalogue::from_body(body, None, None, None).unwrap();
        assert_eq!(catalogue.entries.len(), 1);
        assert_eq!(catalogue.entries[0].id, "ok");
        assert_eq!(catalogue.malformed, 2);
    }

}

