//! JOSM's imagery provider catalogue: parse `maps?format=json`, cache it in the
//! config directory and refresh it in the background.
//!
//! JOSM publishes its imagery index at [`CATALOGUE_URL`] as a JSON array of map
//! entries (`id`, `name`, `type`, `url`, `country-code`, `categories`, ...).
//! The catalogue is a cache, never a startup requirement: the built-in service
//! list is the fallback when no copy exists, and a fetch only ever replaces the
//! list when it succeeds.
//!
//! Nothing here touches the network in a test: [`Catalogue::from_body`] and
//! the cache functions work on text, and the one fetch function is only
//! called from the background thread the UI starts.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};

use crate::imagery::{ImageryPreset, ImagerySource, builtin_presets};

/// JOSM's own imagery index, in JSON.
pub const CATALOGUE_URL: &str = "https://josm.openstreetmap.de/maps?format=json";
/// The cache file name under `<config>/rosm/`.
pub const CACHE_FILE_NAME: &str = "imagery-catalogue.json";
/// The largest catalogue body read into memory; the real one is a few MiB.
pub const MAX_CATALOGUE_BYTES: usize = 32 * 1024 * 1024;

/// One imagery provider from JOSM's index.
#[derive(Clone, Debug, PartialEq, Eq)]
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
    /// Marked as a default provider by JOSM.
    pub default: bool,
    /// Marked as one of the best providers by JOSM.
    pub best: bool,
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
        if url.contains("{-y}") {
            return Err("Inverted {-y} tile coordinates are not supported".to_owned());
        }
        if url.contains("{quadkey}") {
            return Err("Quadkey tile URLs are not supported".to_owned());
        }
        ImagerySource::from_url(&url)
            .map(|_| ())
            .map_err(|error| format!("Unusable URL: {error}"))
    }

    /// Whether the provider applies anywhere (no country restriction).
    pub fn is_global(&self) -> bool {
        self.country_codes.is_empty()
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
    /// match, a worldwide entry, or one JOSM marks default/best.
    pub fn is_suggested(&self, country: Option<&str>) -> bool {
        if self.availability().is_err() {
            return false;
        }
        self.is_global()
            || self.default
            || self.best
            || country.is_some_and(|code| self.matches_country(code))
    }

    /// Short tag list for the provider row, e.g. `tms · DE · photo`.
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
        parts.join(" · ")
    }
}

/// Turns JOSM placeholders into ROSM ones. Unknown placeholders are left in
/// place; [`Entry::availability`] decides whether the result is usable.
pub fn normalize_josm_url(url: &str) -> String {
    let mut out = url.trim().replace("{zoom}", "{z}");
    // `{switch:a,b,c}` picks one subdomain per tile; ROSM's `{s}` does the
    // same from the layer's subdomain list (a, b, c by default).
    while let Some(start) = out.find("{switch:") {
        let Some(end) = out[start..].find('}').map(|end| start + end) else {
            break;
        };
        out.replace_range(start..=end, "{s}");
    }
    out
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

/// Suggested provider indices for a location: country matches first, then
/// worldwide/default/best entries, each alphabetically.
pub fn suggestions(entries: &[Entry], country: Option<&str>) -> Vec<usize> {    let mut local: Vec<usize> = Vec::new();
    let mut global: Vec<usize> = Vec::new();
    for (index, entry) in entries.iter().enumerate() {
        if entry.availability().is_err() {
            continue;
        }
        if country.is_some_and(|code| entry.matches_country(code)) {
            local.push(index);
        } else if entry.is_global() || entry.default || entry.best {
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
#[derive(Clone, Debug, Default, PartialEq, Eq)]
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

    /// Parses the server's JSON body. A malformed entry is counted and
    /// skipped; a body that is not a list at all is an error.
    pub fn from_body(
        body: &str,
        fetched_at: Option<u64>,
        etag: Option<String>,
        last_modified: Option<String>,
    ) -> Result<Self, String> {
        let value: serde_json::Value =
            serde_json::from_str(body).map_err(|error| format!("Not JSON: {error}"))?;
        let maps = match &value {
            serde_json::Value::Array(maps) => maps,
            serde_json::Value::Object(object) => object
                .get("maps")
                .or_else(|| object.get("data"))
                .or_else(|| object.get("entries"))
                .and_then(serde_json::Value::as_array)
                .ok_or_else(|| "The catalogue has no maps list".to_owned())?,
            _ => return Err("The catalogue is not a list of maps".to_owned()),
        };
        let mut entries = Vec::with_capacity(maps.len());
        let mut malformed = 0;
        for map in maps {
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
        default: false,
        best: false,
    }
}

/// Reads one map object. `None` means malformed: a missing/empty name or URL
/// or a field of the wrong type.
fn parse_entry(value: &serde_json::Value) -> Option<Entry> {
    let object = value.as_object()?;
    let text = |key: &str| {
        object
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
    Some(Entry {
        id,
        name,
        kind,
        url,
        attribution: text("attribution").or_else(|| text("attribution-text")),
        attribution_url: text("attribution-url"),
        permission_ref: text("permission-ref"),
        country_codes: string_list(object.get("country-code"))
            .into_iter()
            .flat_map(|code| {
                code.split([',', ';'])
                    .map(|part| part.trim().to_ascii_uppercase())
                    .filter(|part| !part.is_empty())
                    .collect::<Vec<_>>()
            })
            .collect(),
        lang: text("lang"),
        categories: string_list(object.get("categories")),
        icon: text("icon"),
        default: flag(object.get("default")),
        best: flag(object.get("best")),
    })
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
    pub picker_suggested: Vec<usize>,
    /// The country code (and its display name) at the picker centre.
    pub picker_country: Option<String>,
    receiver: Option<Receiver<Result<FetchResult, String>>>,
}

impl Default for CatalogueState {
    fn default() -> Self {
        Self {
            catalogue: Catalogue::builtin_fallback(),
            cache_path: None,
            fetching: false,
            message: None,
            error: None,
            source_dialog: false,
            picker_open: false,
            picker_query: String::new(),
            picker_category: None,
            picker_center: None,
            picker_suggested: Vec::new(),
            picker_country: None,
            receiver: None,
        }
    }
}

impl CatalogueState {
    /// Loads the cache at `path`, or keeps the built-in fallback when it is
    /// missing or broken. Returns whether a cached catalogue was used.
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
                    self.error = Some(format!("{}: {error}", path.display()));
                    self.catalogue = Catalogue::builtin_fallback();
                    false
                }
            },
            Ok(None) => {
                self.catalogue = Catalogue::builtin_fallback();
                false
            }
            Err(error) => {
                self.error = Some(error);
                self.catalogue = Catalogue::builtin_fallback();
                false
            }
        }
    }

    /// Starts the background fetch when one is not already running. The UI
    /// polls [`Self::poll`] every frame, so startup never waits for the network.
    pub fn start_fetch(&mut self) -> bool {
        if self.fetching {
            return false;
        }
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = sender.send(fetch_catalogue(CATALOGUE_URL));
        });
        self.receiver = Some(receiver);
        self.fetching = true;
        self.error = None;
        self.message = Some("Updating the imagery list…".to_owned());
        true
    }

    /// Applies a finished fetch. Returns whether the catalogue changed.
    pub fn poll(&mut self) -> bool {
        let Some(receiver) = &self.receiver else {
            return false;
        };
        let result = match receiver.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return false,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.receiver = None;
                self.fetching = false;
                self.error = Some("The imagery list update stopped".to_owned());
                return false;
            }
        };
        self.receiver = None;
        self.fetching = false;
        match result {
            Ok(fetched) => {
                let fetched_at = unix_now();
                match Catalogue::from_body(
                    &fetched.body,
                    Some(fetched_at),
                    fetched.etag.clone(),
                    fetched.last_modified.clone(),
                ) {
                    Ok(catalogue) => {
                        self.catalogue = catalogue;
                        self.message = Some("Imagery list updated".to_owned());
                        self.error = None;
                        if let Some(path) = &self.cache_path {
                            let cache = CatalogueCache {
                                fetched_at,
                                etag: fetched.etag,
                                last_modified: fetched.last_modified,
                                body: fetched.body,
                            };
                            if let Err(error) = save_cache(path, &cache) {
                                self.error = Some(error);
                            }
                        }
                        true
                    }
                    Err(error) => {
                        self.error = Some(format!("The imagery list was not understood: {error}"));
                        false
                    }
                }
            }
            Err(error) => {
                self.error = Some(format!("Could not update the imagery list: {error}"));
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
    fn the_fixture_parses_with_two_malformed_entries_skipped() {
        let catalogue = fixture_catalogue();
        assert_eq!(catalogue.malformed, 2);
        assert_eq!(catalogue.entries.len(), 8);
        assert!(!catalogue.fallback);
        let bayern = catalogue
            .entries
            .iter()
            .find(|entry| entry.id == "bayern-dop20")
            .unwrap();
        assert_eq!(bayern.kind, "wms");
        assert_eq!(bayern.country_codes, vec!["DE"]);
        assert_eq!(bayern.categories, vec!["photo"]);
        assert_eq!(bayern.attribution.as_deref(), Some("Bayerische Vermessungsverwaltung"));
        assert_eq!(
            bayern.attribution_url.as_deref(),
            Some("https://geodaten.bayern.de")
        );
        assert_eq!(bayern.permission_ref.as_deref(), Some("https://example.test/permission"));
    }

    #[test]
    fn categories_group_the_entries() {
        let catalogue = fixture_catalogue();
        let groups = group_by_category(&catalogue.entries);
        let ids: Vec<&str> = groups.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(ids, vec!["cadastre", "map", "photo", "topo"]);
        let photo = groups.iter().find(|(id, _)| id == "photo").unwrap();
        assert_eq!(photo.1.len(), 4);
        assert_eq!(category_label("photo"), "Photo");
        assert_eq!(category_label("topo"), "Topo");
        assert_eq!(category_label("somethingNew"), "SomethingNew");
        assert_eq!(category_ids(&catalogue.entries).len(), 4);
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
        assert_eq!(matching, vec!["Bavaria DOP20"]);
        assert!(catalogue.entries[0].matches_country("DE") == false);
        assert!(catalogue.entries[0].is_global());
    }

    #[test]
    fn an_unsupported_type_stays_listed_but_disabled() {
        let catalogue = fixture_catalogue();
        let bing = catalogue
            .entries
            .iter()
            .find(|entry| entry.id == "bing-aerial")
            .unwrap();
        let reason = bing.availability().unwrap_err();
        assert!(reason.contains("bing"), "{reason}");
        assert!(!bing.is_suggested(Some("DE")));
        let osm = catalogue
            .entries
            .iter()
            .find(|entry| entry.id == "osm-standard")
            .unwrap();
        assert!(osm.availability().is_ok());
    }

    #[test]
    fn josm_placeholders_are_normalised() {
        assert_eq!(
            normalize_josm_url("https://{switch:a,b,c}.tiles.test/{zoom}/{x}/{y}.png"),
            "https://{s}.tiles.test/{z}/{x}/{y}.png"
        );
        let catalogue = fixture_catalogue();
        let satellite = catalogue
            .entries
            .iter()
            .find(|entry| entry.id == "world-satellite")
            .unwrap();
        assert_eq!(
            satellite.rosm_url(),
            "https://{s}.tiles.test/{z}/{x}/{y}.png"
        );
    }

    #[test]
    fn suggestions_put_the_local_provider_first_then_global_ones() {
        let catalogue = fixture_catalogue();
        let suggested = suggestions(&catalogue.entries, Some("DE"));
        let names: Vec<&str> = suggested
            .iter()
            .map(|index| catalogue.entries[*index].name.as_str())
            .collect();
        assert_eq!(names[0], "Bavaria DOP20");
        assert!(names.contains(&"OpenStreetMap Standard"));
        assert!(names.contains(&"World satellite"));
        assert!(!names.contains(&"Italy orthophoto"));
        assert!(!names.contains(&"Bing aerial imagery"));
        //No country under the centre still suggests the worldwide ones.
        let no_country = suggestions(&catalogue.entries, None);
        assert!(no_country
            .iter()
            .all(|index| catalogue.entries[*index].is_global()
                || catalogue.entries[*index].default
                || catalogue.entries[*index].best));
        assert!(has_country_match(&catalogue.entries, Some("DE")));
        assert!(!has_country_match(&catalogue.entries, Some("FR")));
        assert!(!has_country_match(&catalogue.entries, None));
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
        assert_eq!(loaded.catalogue().unwrap().entries.len(), 8);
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
        assert_eq!(state.catalogue.entries.len(), 8);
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
        assert!(state.error.as_deref().unwrap().contains("cache"));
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
}
