//! Imagery service presets.
//!
//! JOSM ships its background services as imagery XML (`<maps><map .../>`).
//! This module keeps a small built-in list so ROSM works without any file and
//! reads the same XML subset from the installed locations: the map name, its
//! URL template and attribution. The URL may be a `{z}/{x}/{y}` tile service
//! or a WMS `GetMap` template with `{bbox}`, `{width}` and `{height}`.

use std::path::{Path, PathBuf};

use crate::map::unproject;

/// The edge length of one imagery tile request, in pixels. 256 keeps a WMS
/// `GetMap` small (a 256x256 PNG is a few tens of KiB) while still matching the
/// slippy tile resolution the map draws at.
pub const TILE_SIZE: u32 = 256;

/// The default WMS image format.
pub const WMS_DEFAULT_FORMAT: &str = "image/png";
/// The default WMS protocol version (1.1.1 uses `SRS`, 1.3.0 uses `CRS`).
pub const WMS_DEFAULT_VERSION: &str = "1.1.1";
/// The default WMS coordinate reference system.
pub const WMS_DEFAULT_CRS: &str = "EPSG:3857";

/// Where one imagery layer's pixels come from.
///
/// Old sessions and settings stored a plain URL string; [`ImagerySource::from_url`]
/// turns those into a slippy template when they carry `{z}/{x}/{y}`, a WMS
/// request when they name `SERVICE=WMS` and a `LAYERS`, and a generic template
/// when they carry a coordinate placeholder such as `{bbox}`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ImagerySource {
    /// A `{z}/{x}/{y}` slippy tile template (optionally with `{s}` hosts).
    Slippy { template: String },
    /// A WMS `GetMap` service: a base URL plus its request parameters.
    Wms(WmsSource),
    /// An arbitrary HTTP template with `{bbox}` or `{minx}/{miny}/{maxx}/{maxy}`.
    Template { template: String },
}

/// The parameters of a WMS `GetMap` request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WmsSource {
    /// The service endpoint, without the `GetMap` query.
    pub base_url: String,
    /// Comma-separated layer names (`LAYERS`).
    pub layers: String,
    /// Comma-separated style names (`STYLES`), empty for the server default.
    pub styles: String,
    /// The image format (`FORMAT`), normally `image/png`.
    pub format: String,
    /// The WMS version; 1.1.1 sends `SRS`, 1.3.0 sends `CRS`.
    pub version: String,
    /// The requested CRS, `EPSG:3857` (default) or `EPSG:4326`.
    pub crs: String,
    /// Whether to ask for a transparent background (`TRANSPARENT`).
    pub transparent: bool,
}

impl WmsSource {
    /// A WMS source for `base_url` with the usual defaults.
    pub fn new(base_url: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into(),
            layers: String::new(),
            styles: String::new(),
            format: WMS_DEFAULT_FORMAT.to_owned(),
            version: WMS_DEFAULT_VERSION.to_owned(),
            crs: WMS_DEFAULT_CRS.to_owned(),
            transparent: true,
        }
    }

    /// Checks the fields the dialog edits; used before a layer is added.
    pub fn validate(&self) -> Result<(), String> {
        if !is_http_url(&self.base_url) {
            return Err("The WMS base URL must start with http:// or https://".to_owned());
        }
        if self.layers.trim().is_empty() {
            return Err("Enter at least one WMS layer name".to_owned());
        }
        if self.format.trim().is_empty() {
            return Err("Enter a WMS image format such as image/png".to_owned());
        }
        if self.version.trim().is_empty() {
            return Err("Enter a WMS version such as 1.1.1 or 1.3.0".to_owned());
        }
        if !matches!(normalize_crs(&self.crs).as_str(), "EPSG:3857" | "EPSG:4326") {
            return Err("The WMS CRS must be EPSG:3857 or EPSG:4326".to_owned());
        }
        Ok(())
    }

    /// The `GetMap` URL template with `{bbox}`, `{width}` and `{height}` in
    /// place of the per-tile values. This is also the session serialisation, so
    /// parsing it back recovers every field.
    pub fn to_url(&self) -> String {
        let mut params: Vec<(&str, String)> = vec![
            ("SERVICE", "WMS".to_owned()),
            ("VERSION", self.version.clone()),
            ("REQUEST", "GetMap".to_owned()),
            ("LAYERS", self.layers.clone()),
            ("STYLES", self.styles.clone()),
            ("FORMAT", self.format.clone()),
            (
                "TRANSPARENT",
                if self.transparent { "TRUE" } else { "FALSE" }.to_owned(),
            ),
            ("WIDTH", "{width}".to_owned()),
            ("HEIGHT", "{height}".to_owned()),
        ];
        let crs_key = if self.version.trim() == "1.3.0" { "CRS" } else { "SRS" };
        params.push((crs_key, normalize_crs(&self.crs)));
        params.push(("BBOX", "{bbox}".to_owned()));
        join_query(&self.base_url, &params)
    }

    /// The `GetMap` URL for one tile bbox and size.
    fn getmap_url(&self, bbox: &str, width: u32, height: u32) -> String {
        let mut params: Vec<(&str, String)> = vec![
            ("SERVICE", "WMS".to_owned()),
            ("VERSION", self.version.clone()),
            ("REQUEST", "GetMap".to_owned()),
            ("LAYERS", self.layers.clone()),
            ("STYLES", self.styles.clone()),
            ("FORMAT", self.format.clone()),
            (
                "TRANSPARENT",
                if self.transparent { "TRUE" } else { "FALSE" }.to_owned(),
            ),
            ("WIDTH", width.to_string()),
            ("HEIGHT", height.to_string()),
        ];
        let crs_key = if self.version.trim() == "1.3.0" { "CRS" } else { "SRS" };
        params.push((crs_key, normalize_crs(&self.crs)));
        params.push(("BBOX", bbox.to_owned()));
        join_query(&self.base_url, &params)
    }

    /// Reads a `GetMap` URL back into its fields. Unknown parameters are
    /// dropped; the ones this source regenerates are all that matter.
    pub fn from_url(url: &str) -> Self {
        let (base, query) = split_query(url);
        let mut source = Self::new(base);
        for (key, value) in query_pairs(query) {
            let value = percent_decode(&value);
            match key.to_ascii_uppercase().as_str() {
                "LAYERS" | "LAYER" => source.layers = value,
                "STYLES" => source.styles = value,
                "FORMAT" => source.format = value,
                "VERSION" => source.version = value,
                "CRS" | "SRS" => source.crs = normalize_crs(&value),
                "TRANSPARENT" => {
                    source.transparent =
                        matches!(value.to_ascii_lowercase().as_str(), "true" | "1" | "yes")
                }
                _ => {}
            }
        }
        source
    }
}

impl ImagerySource {
    /// Classifies a stored URL. Old sessions only have this string, so the
    /// order matters: a WMS request also carries `{bbox}`, and only a URL
    /// without any coordinate placeholder is rejected.
    pub fn from_url(url: &str) -> Result<Self, String> {
        let url = url.trim();
        if url.is_empty() {
            return Err("Enter an imagery URL".to_owned());
        }
        if !is_http_url(url) {
            return Err("Imagery URLs must start with http:// or https://".to_owned());
        }
        let lower = url.to_ascii_lowercase();
        let names_wms = lower.contains("service=wms")
            || (query_has_key(url, "layers") && lower.contains("request=getmap"));
        if names_wms {
            let wms = WmsSource::from_url(url);
            if !wms.layers.trim().is_empty() {
                return Ok(Self::Wms(wms));
            }
        }
        if url.contains("{z}") && url.contains("{x}") && (url.contains("{y}") || url.contains("{-y}"))
        {
            return Ok(Self::Slippy {
                template: url.to_owned(),
            });
        }
        if has_coordinate_placeholder(url) {
            return Ok(Self::Template {
                template: url.to_owned(),
            });
        }
        Err(
            "The URL needs {z}, {x} and {y} (or {-y}), or a {bbox} or \
             {minx}/{miny}/{maxx}/{maxy} placeholder"
                .to_owned(),
        )
    }

    /// A short label for the layer list.
    #[cfg(test)]
    pub fn kind_label(&self) -> &'static str {
        match self {
            Self::Slippy { .. } => "Slippy",
            Self::Wms(_) => "WMS",
            Self::Template { .. } => "Template",
        }
    }

    /// The URL as stored in a session or setting. For WMS this is the
    /// `GetMap` template, which parses back into the same source.
    pub fn to_url(&self) -> String {
        match self {
            Self::Slippy { template } | Self::Template { template } => template.clone(),
            Self::Wms(wms) => wms.to_url(),
        }
    }

    /// The URL of one tile, with `{s}` picking from `subdomains`.
    pub fn tile_url(&self, z: u32, x: u32, y: u32, subdomains: &[String]) -> String {
        match self {
            Self::Slippy { template } | Self::Template { template } => {
                fill_placeholders(template, z, x, y, subdomains)
            }
            Self::Wms(wms) => {
                let (bbox, _) = tile_bbox(z, x, y);
                let bbox = if normalize_crs(&wms.crs) == "EPSG:4326" {
                    let (min_lat, min_lon, max_lat, max_lon) = tile_bounds(x, y, z);
                    if wms.version.trim() == "1.3.0" {
                        // WMS 1.3.0 uses latitude first for EPSG:4326.
                        format!("{min_lat:.6},{min_lon:.6},{max_lat:.6},{max_lon:.6}")
                    } else {
                        format!("{min_lon:.6},{min_lat:.6},{max_lon:.6},{max_lat:.6}")
                    }
                } else {
                    let (min_x, min_y, max_x, max_y) = bbox;
                    format!("{min_x:.6},{min_y:.6},{max_x:.6},{max_y:.6}")
                };
                wms.getmap_url(&bbox, TILE_SIZE, TILE_SIZE)
            }
        }
    }
}

/// Whether `url` starts with an http or https scheme. Nothing else is ever
/// fetched (a `file://` template would read the local disk).
pub fn is_http_url(url: &str) -> bool {
    let lower = url.trim().to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://")
}

/// Whether a template has a coordinate placeholder: `{bbox}` or all four
/// `{minx}`, `{miny}`, `{maxx}`, `{maxy}` corners.
pub fn has_coordinate_placeholder(template: &str) -> bool {
    template.contains("{bbox}")
        || (template.contains("{minx}")
            && template.contains("{miny}")
            && template.contains("{maxx}")
            && template.contains("{maxy}"))
}

/// Fills the documented placeholders of a generic template.
fn fill_placeholders(template: &str, z: u32, x: u32, y: u32, subdomains: &[String]) -> String {
    // TMS `{-y}` counts rows from the south: the inverted row for this zoom.
    let inverted_y = ((1u64 << z.min(62)) - 1).saturating_sub(u64::from(y));
    let mut url = template
        .replace("{z}", &z.to_string())
        .replace("{x}", &x.to_string())
        .replace("{-y}", &inverted_y.to_string())
        .replace("{y}", &y.to_string());
    if url.contains("{s}") {
        let subdomain = if subdomains.is_empty() {
            crate::layers::DEFAULT_SUBDOMAINS[0]
        } else {
            subdomains[(u64::from(x) + u64::from(y)) as usize % subdomains.len()].as_str()
        };
        url = url.replace("{s}", subdomain);
    }
    if url.contains("{bbox}") || url.contains("{minx}") {
        let (min_x, min_y, max_x, max_y) = web_mercator_tile_bbox(z, x, y);
        url = url
            .replace("{bbox}", &format!("{min_x:.6},{min_y:.6},{max_x:.6},{max_y:.6}"))
            .replace("{minx}", &format!("{min_x:.6}"))
            .replace("{miny}", &format!("{min_y:.6}"))
            .replace("{maxx}", &format!("{max_x:.6}"))
            .replace("{maxy}", &format!("{max_y:.6}"));
    }
    url.replace("{width}", &TILE_SIZE.to_string())
        .replace("{height}", &TILE_SIZE.to_string())
        .replace("{proj}", "EPSG:3857")
        .replace("{srs}", "EPSG:3857")
        // ArcGIS-style WMS asks for the numeric well-known id of the CRS.
        .replace("{wkid}", "3857")
}

/// The Web Mercator (EPSG:3857) bounds of one tile:
/// (min_x, min_y, max_x, max_y) in metres, north at the smaller `y`.
pub fn web_mercator_tile_bbox(z: u32, x: u32, y: u32) -> (f64, f64, f64, f64) {
    const HALF_WORLD: f64 = 20_037_508.342_789_244;
    let size = 2.0 * HALF_WORLD / 2f64.powi(z as i32);
    let min_x = -HALF_WORLD + x as f64 * size;
    let max_x = min_x + size;
    let max_y = HALF_WORLD - y as f64 * size;
    let min_y = max_y - size;
    (min_x, min_y, max_x, max_y)
}

/// The geographic bounds of one tile: (min_lat, min_lon, max_lat, max_lon).
pub fn tile_bounds(x: u32, y: u32, z: u32) -> (f64, f64, f64, f64) {
    let n = 2f64.powi(z as i32);
    let min_lon = x as f64 / n * 360.0 - 180.0;
    let max_lon = (x + 1) as f64 / n * 360.0 - 180.0;
    let north = unproject(0.0, 180.0 - y as f64 / n * 360.0).0;
    let south = unproject(0.0, 180.0 - (y + 1) as f64 / n * 360.0).0;
    (south, min_lon, north, max_lon)
}

/// The EPSG:3857 bbox and the tile size for one tile, kept in one place so the
/// WMS and generic paths agree.
fn tile_bbox(z: u32, x: u32, y: u32) -> ((f64, f64, f64, f64), u32) {
    (web_mercator_tile_bbox(z, x, y), TILE_SIZE)
}

fn normalize_crs(crs: &str) -> String {
    let crs = crs.trim().to_ascii_uppercase();
    if crs == "3857" {
        "EPSG:3857".to_owned()
    } else if crs == "4326" {
        "EPSG:4326".to_owned()
    } else {
        crs
    }
}

/// Splits a URL into its base and query (without the `?`).
fn split_query(url: &str) -> (&str, &str) {
    match url.split_once('?') {
        Some((base, query)) => (base, query),
        None => (url, ""),
    }
}

fn query_pairs(query: &str) -> Vec<(String, String)> {
    query
        .split('&')
        .filter(|pair| !pair.is_empty())
        .map(|pair| match pair.split_once('=') {
            Some((key, value)) => (key.to_owned(), value.to_owned()),
            None => (pair.to_owned(), String::new()),
        })
        .collect()
}

fn query_has_key(url: &str, wanted: &str) -> bool {
    let (_, query) = split_query(url);
    query_pairs(query)
        .iter()
        .any(|(key, _)| key.eq_ignore_ascii_case(wanted))
}

/// Appends `params` to `base` with `&` or `?` as needed, percent-encoding the
/// values that would otherwise break the query or the session line.
fn join_query(base: &str, params: &[(&str, String)]) -> String {
    let mut url = base.trim().trim_end_matches(['?', '&']).to_owned();
    url.push(if url.contains('?') { '&' } else { '?' });
    for (index, (key, value)) in params.iter().enumerate() {
        if index > 0 {
            url.push('&');
        }
        url.push_str(key);
        url.push('=');
        url.push_str(&percent_encode(value));
    }
    url
}

fn percent_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '%' => out.push_str("%25"),
            ' ' => out.push_str("%20"),
            '&' => out.push_str("%26"),
            '#' => out.push_str("%23"),
            '\n' => out.push_str("%0A"),
            '\r' => out.push_str("%0D"),
            _ => out.push(ch),
        }
    }
    out
}

fn percent_decode(value: &str) -> String {
    // Same byte-wise decoder as the session/OAuth query parser: never slice
    // the string at a byte that may be inside a multi-byte character.
    crate::settings::percent_decode(value)
}

/// One imagery service from the built-in list or an imagery XML file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImageryPreset {
    pub name: String,
    /// The tile/GetMap URL template.
    pub url: String,
    pub attribution: Option<String>,
    /// The JOSM `type` attribute (`tms`, `wms`, ...), when the file names one.
    pub kind: Option<String>,
}

impl ImageryPreset {
    /// Whether the URL parses into a fetchable source: a slippy template, a
    /// WMS `GetMap` service or a generic template with coordinate placeholders.
    pub fn is_usable(&self) -> bool {
        ImagerySource::from_url(&self.url).is_ok()
    }

    /// The parsed source, or why the URL is not usable.
    pub fn source(&self) -> Result<ImagerySource, String> {
        ImagerySource::from_url(&self.url)
    }

    pub fn label(&self) -> String {
        match &self.attribution {
            Some(attribution) if !attribution.is_empty() => {
                format!("{} - {attribution}", self.name)
            }
            _ => self.name.clone(),
        }
    }
}

/// The built-in services, all keyless and usable out of the box.
pub fn builtin_presets() -> Vec<ImageryPreset> {
    const BUILTIN: &[(&str, &str, &str)] = &[
        (
            "OpenStreetMap Standard",
            "https://tile.openstreetmap.org/{z}/{x}/{y}.png",
            "© OpenStreetMap contributors",
        ),
        (
            "CyclOSM",
            "https://tile-cyclosm.openstreetmap.fr/cyclosm/{z}/{x}/{y}.png",
            "© OpenStreetMap contributors, CyclOSM",
        ),
        (
            "Humanitarian",
            "https://a.tile.openstreetmap.fr/hot/{z}/{x}/{y}.png",
            "© OpenStreetMap contributors, HOT",
        ),
        (
            "OpenTopoMap",
            "https://a.tile.opentopomap.org/{z}/{x}/{y}.png",
            "© OpenStreetMap contributors, SRTM, OpenTopoMap",
        ),
        (
            "OSM France",
            "https://tile.openstreetmap.fr/osmfr/{z}/{x}/{y}.png",
            "© OpenStreetMap contributors, OSM France",
        ),
        (
            "Esri World Imagery",
            "https://server.arcgisonline.com/ArcGIS/rest/services/World_Imagery/MapServer/tile/{z}/{y}/{x}",
            "Esri, Maxar, Earthstar Geographics",
        ),
    ];
    BUILTIN
        .iter()
        .map(|(name, url, attribution)| ImageryPreset {
            name: (*name).to_owned(),
            url: (*url).to_owned(),
            attribution: Some((*attribution).to_owned()),
            kind: Some("tms".to_owned()),
        })
        .collect()
}

/// Reads the `<map>` entries of a JOSM imagery XML document, skipping ones
/// without a usable URL.
pub fn parse_imagery_xml(text: &str) -> (Vec<ImageryPreset>, Vec<String>) {
    let mut presets = Vec::new();
    let mut warnings = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find("<map") {
        let after = &rest[start + 4..];
        // `<map>` must be followed by whitespace or `>`; `<maps>` is the root.
        let Some(first) = after.chars().next() else {
            break;
        };
        if !first.is_whitespace() && first != '>' && first != '/' {
            rest = after;
            continue;
        }
        let Some(end) = after.find('>') else {
            warnings.push("unterminated <map> element".to_owned());
            break;
        };
        let tag = &after[..end];
        rest = &after[end + 1..];
        let attrs = parse_attributes(tag);
        let url = attrs
            .iter()
            .find(|(key, _)| key == "url")
            .map(|(_, value)| value.clone())
            .unwrap_or_default();
        if url.is_empty() {
            warnings.push("a <map> entry has no url".to_owned());
            continue;
        }
        let name = attrs
            .iter()
            .find(|(key, _)| key == "name")
            .map(|(_, value)| value.clone())
            .or_else(|| {
                attrs
                    .iter()
                    .find(|(key, _)| key == "id")
                    .map(|(_, value)| value.clone())
            })
            .unwrap_or_else(|| "Imagery".to_owned());
        let preset = ImageryPreset {
            name,
            url,
            attribution: attrs
                .iter()
                .find(|(key, _)| key == "attribution")
                .map(|(_, value)| unescape(value)),
            kind: attrs
                .iter()
                .find(|(key, _)| key == "type")
                .map(|(_, value)| value.clone()),
        };
        if preset.is_usable() {
            presets.push(preset);
        } else {
            warnings.push(format!(
                "{} has no {{z}}/{{x}}/{{y}} or WMS placeholders",
                preset.name
            ));
        }
    }
    (presets, warnings)
}

/// Parses `name="value"` / `name='value'` attributes of one tag body.
fn parse_attributes(tag: &str) -> Vec<(String, String)> {
    let mut attrs = Vec::new();
    let bytes = tag.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        while index < bytes.len() && (bytes[index] as char).is_whitespace() {
            index += 1;
        }
        let key_start = index;
        while index < bytes.len() && !(bytes[index] as char).is_whitespace() && bytes[index] != b'='
        {
            index += 1;
        }
        let key = &tag[key_start..index];
        while index < bytes.len() && (bytes[index] as char).is_whitespace() {
            index += 1;
        }
        if index >= bytes.len() || bytes[index] != b'=' {
            continue;
        }
        index += 1;
        while index < bytes.len() && (bytes[index] as char).is_whitespace() {
            index += 1;
        }
        if index >= bytes.len() {
            break;
        }
        let quote = bytes[index];
        if quote != b'"' && quote != b'\'' {
            continue;
        }
        index += 1;
        let value_start = index;
        while index < bytes.len() && bytes[index] != quote {
            index += 1;
        }
        if !key.is_empty() {
            attrs.push((key.to_owned(), unescape(&tag[value_start..index])));
        }
        index += 1;
    }
    attrs
}

fn unescape(value: &str) -> String {
    value
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

/// `ROSM_IMAGERY` (a `:`-separated list of files or directories), else the
/// ROSM and JOSM imagery XML files when they exist.
pub fn installed_imagery_paths() -> Vec<PathBuf> {
    if let Ok(value) = std::env::var("ROSM_IMAGERY") {
        return value
            .split(':')
            .map(str::trim)
            .filter(|path| !path.is_empty())
            .map(PathBuf::from)
            .collect();
    }
    let mut paths = Vec::new();
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        let candidates = [
            home.join(".config/rosm/imagery.xml"),
            home.join(".josm/imagery.xml"),
        ];
        paths.extend(candidates.into_iter().filter(|path| path.is_file()));
    }
    paths
}

/// The built-in presets followed by every installed file's entries.
pub fn load_presets() -> (Vec<ImageryPreset>, Vec<String>) {
    let mut presets = builtin_presets();
    let mut warnings = Vec::new();
    for path in installed_imagery_paths() {
        for file in xml_files(&path) {
            match std::fs::read_to_string(&file) {
                Ok(text) => {
                    let (found, problems) = parse_imagery_xml(&text);
                    presets.extend(found);
                    warnings.extend(
                        problems
                            .into_iter()
                            .map(|warning| format!("{}: {warning}", file.display())),
                    );
                }
                Err(error) => warnings.push(format!("cannot read {}: {error}", file.display())),
            }
        }
    }
    // A user file may redefine a built-in service; keep the last (user) one.
    let mut deduped: Vec<ImageryPreset> = Vec::new();
    for preset in presets {
        deduped.retain(|existing| existing.name != preset.name);
        deduped.push(preset);
    }
    (deduped, warnings)
}

fn xml_files(path: &Path) -> Vec<PathBuf> {
    if path.is_dir() {
        match std::fs::read_dir(path) {
            Ok(entries) => {
                let mut files: Vec<PathBuf> = entries
                    .filter_map(|entry| entry.ok().map(|entry| entry.path()))
                    .filter(|path| {
                        path.extension()
                            .and_then(|extension| extension.to_str())
                            .is_some_and(|extension| extension.eq_ignore_ascii_case("xml"))
                    })
                    .collect();
                files.sort();
                files
            }
            Err(_) => Vec::new(),
        }
    } else {
        vec![path.to_path_buf()]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"<maps>
      <map id="osm" name="OSM" type="tms"
           url="https://tile.test/{z}/{x}/{y}.png"
           attribution="&copy; OSM &amp; friends"/>
      <map id="wms" name="WMS layer" type="wms"
           url="https://wms.test/getmap?SERVICE=WMS&amp;WIDTH={width}&amp;HEIGHT={height}&amp;BBOX={bbox}" />
      <map id="bing" name="Bing" type="bing" url="https://bing.test/"/>
      <map id="empty" name="No URL"/>
      <map id="broken" name="No placeholders" url="https://plain.test/tile.png"/>
    </maps>"#;

    #[test]
    fn builtin_presets_are_usable_and_unique() {
        let presets = builtin_presets();
        assert!(presets.len() >= 5);
        for preset in &presets {
            assert!(preset.is_usable(), "{} is not usable", preset.name);
        }
        let mut names: Vec<&str> = presets.iter().map(|preset| preset.name.as_str()).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), presets.len());
    }

    #[test]
    fn old_urls_become_slippy_template_or_wms_sources() {
        assert!(matches!(
            ImagerySource::from_url("https://tiles.test/{z}/{x}/{y}.png").unwrap(),
            ImagerySource::Slippy { .. }
        ));
        assert!(matches!(
            ImagerySource::from_url(
                "https://wms.test/get?BBOX={bbox}&WIDTH={width}&HEIGHT={height}"
            )
            .unwrap(),
            ImagerySource::Template { .. }
        ));
        assert!(matches!(
            ImagerySource::from_url(
                "https://wms.test/get?minx={minx}&miny={miny}&maxx={maxx}&maxy={maxy}"
            )
            .unwrap(),
            ImagerySource::Template { .. }
        ));
        assert!(matches!(
            ImagerySource::from_url("https://wms.test/wms?SERVICE=WMS&LAYERS=ortho").unwrap(),
            ImagerySource::Wms(_)
        ));
    }

    #[test]
    fn a_url_without_a_coordinate_placeholder_is_rejected() {
        let error = ImagerySource::from_url("https://tiles.test/plain.png").unwrap_err();
        assert!(error.contains("{z}"), "{error}");
        assert!(ImagerySource::from_url("").is_err());
    }

    #[test]
    fn only_http_urls_are_accepted() {
        assert!(ImagerySource::from_url("file:///etc/passwd/{z}/{x}/{y}").is_err());
        assert!(ImagerySource::from_url("ftp://tiles.test/{z}/{x}/{y}").is_err());
        assert!(ImagerySource::from_url("https://tiles.test/{z}/{x}/{y}").is_ok());
    }

    #[test]
    fn tms_inverted_y_and_arcgis_wkid_are_filled() {
        let source = ImagerySource::from_url("https://tiles.test/{z}/{x}/{-y}.png").unwrap();
        assert_eq!(source.tile_url(2, 0, 0, &[]), "https://tiles.test/2/0/3.png");
        assert_eq!(source.tile_url(2, 1, 3, &[]), "https://tiles.test/2/1/0.png");
        let wms = ImagerySource::Template {
            template: "https://wms.test/get?BBOX={bbox}&WIDTH={width}&HEIGHT={height}&WKID={wkid}"
                .to_owned(),
        };
        assert!(wms.tile_url(0, 0, 0, &[]).contains("WKID=3857"));
    }

    #[test]
    fn a_wms_source_round_trips_through_its_url() {
        let mut wms = WmsSource::new("https://wms.test/geoserver/wms");
        wms.layers = "ortho:photo".to_owned();
        wms.styles = "bright".to_owned();
        wms.format = "image/jpeg".to_owned();
        wms.version = "1.3.0".to_owned();
        wms.crs = "EPSG:4326".to_owned();
        wms.transparent = false;
        let source = ImagerySource::Wms(wms.clone());
        let parsed = ImagerySource::from_url(&source.to_url()).unwrap();
        assert_eq!(parsed, source);
    }

    #[test]
    fn imagery_xml_reads_maps_and_skips_unusable_ones() {
        let (presets, warnings) = parse_imagery_xml(SAMPLE);
        assert_eq!(presets.len(), 2);
        assert_eq!(presets[0].name, "OSM");
        assert_eq!(presets[0].kind.as_deref(), Some("tms"));
        assert_eq!(presets[0].url, "https://tile.test/{z}/{x}/{y}.png");
        assert_eq!(
            presets[0].attribution.as_deref(),
            Some("&copy; OSM & friends")
        );
        assert!(presets[1].url.contains("{bbox}"));
        assert_eq!(warnings.len(), 3, "{warnings:?}");
        assert!(warnings.iter().any(|warning| warning.contains("Bing")));
        assert!(warnings.iter().any(|warning| warning.contains("no url")));
        assert!(
            warnings
                .iter()
                .any(|warning| warning.contains("No placeholders"))
        );
    }

    #[test]
    fn attributes_accept_single_quotes_and_entities() {
        let attrs = parse_attributes(r#" id='a' name="B &amp; C" type="tms""#);
        assert_eq!(attrs[0], ("id".to_owned(), "a".to_owned()));
        assert_eq!(attrs[1], ("name".to_owned(), "B & C".to_owned()));
        assert_eq!(attrs[2].0, "type");
    }

    #[test]
    fn an_unterminated_map_is_a_warning() {
        let (presets, warnings) = parse_imagery_xml("<maps><map name='x' url='y'");
        assert!(presets.is_empty());
        assert!(warnings[0].contains("unterminated"));
    }

    #[test]
    fn percent_decoding_never_slices_inside_a_character() {
        assert_eq!(percent_decode("%€"), "%€");
        assert_eq!(percent_decode("%aé"), "%aé");
        assert_eq!(percent_decode("%7Bz%7D"), "{z}");
    }
}
