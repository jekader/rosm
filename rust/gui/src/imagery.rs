//! Imagery service presets.
//!
//! JOSM ships its background services as imagery XML (`<maps><map .../>`).
//! This module keeps a small built-in list so ROSM works without any file and
//! reads the same XML subset from the installed locations: the map name, its
//! URL template and attribution. The URL may be a `{z}/{x}/{y}` tile service
//! or a WMS `GetMap` template with `{bbox}`, `{width}` and `{height}`.

use std::path::{Path, PathBuf};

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
    /// Whether the template can be fetched as map tiles: either `{z}/{x}/{y}`
    /// or a WMS `{bbox}` request.
    pub fn is_usable(&self) -> bool {
        let url = &self.url;
        (url.contains("{z}") && url.contains("{x}") && url.contains("{y}"))
            || (url.contains("{bbox}") && url.contains("{width}") && url.contains("{height}"))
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
        while index < bytes.len()
            && !(bytes[index] as char).is_whitespace()
            && bytes[index] != b'='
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
            attrs.push((
                key.to_owned(),
                unescape(&tag[value_start..index]),
            ));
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
    fn imagery_xml_reads_maps_and_skips_unusable_ones() {
        let (presets, warnings) = parse_imagery_xml(SAMPLE);
        assert_eq!(presets.len(), 2);
        assert_eq!(presets[0].name, "OSM");
        assert_eq!(presets[0].kind.as_deref(), Some("tms"));
        assert_eq!(
            presets[0].url,
            "https://tile.test/{z}/{x}/{y}.png"
        );
        assert_eq!(
            presets[0].attribution.as_deref(),
            Some("&copy; OSM & friends")
        );
        assert!(presets[1].url.contains("{bbox}"));
        assert_eq!(warnings.len(), 3, "{warnings:?}");
        assert!(warnings.iter().any(|warning| warning.contains("Bing")));
        assert!(warnings.iter().any(|warning| warning.contains("no url")));
        assert!(warnings.iter().any(|warning| warning.contains("No placeholders")));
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
}
