//! The Rust port of `src/org/openstreetmap/josm/data/projection/`.
//!
//! Ten `public static` functions: the `+proj=…` parameter parser, `+init=` resolution,
//! angle parsing, and the EPSG/base-projection/ellipsoid/datum/nadgrid listings.
//!
//! The traps here:
//!   - Java `HashMap`/`HashSet` iteration order (bucket order of the *spread* hash,
//!     `h ^ (h >>> 16)`) reaches the JSON output. `hashmap_order` reproduces it, since the
//!     port must match the recorded key order exactly.
//!   - Java `String.trim()` removes only `<= U+0020`, while `Utils.WHITE_SPACES_PATTERN`
//!     splits on Unicode whitespace. Reproduced with a Java-style trim plus a `\s+` split.
//!   - Java regex `\d` is ASCII-only; the `+proj` key pattern and the DMS angle pattern use
//!     ASCII classes and (for DMS) a look-ahead, matched with `fancy-regex`.

#![forbid(unsafe_code)]

use std::sync::OnceLock;

use fancy_regex::Regex;
use serde_json::{Map, Value};

const PCE: &str = "ProjectionConfigurationException";

/// Java's `String.hashCode` over UTF-16 code units, with `int` wraparound.
fn java_hash(s: &str) -> i32 {
    let mut h: i32 = 0;
    for unit in s.encode_utf16() {
        h = h.wrapping_mul(31).wrapping_add(unit as i32);
    }
    h
}

/// Java's `HashMap` spread: `h ^ (h >>> 16)`.
fn spread(h: i32) -> i32 {
    (h as u32 ^ (h as u32 >> 16)) as i32
}

fn bucket(key: &str, capacity: usize) -> usize {
    (spread(java_hash(key)) as usize) & (capacity - 1)
}

/// Reorders `entries` (in insertion order) into Java `HashMap` iteration order:
/// buckets in table order, entries within a bucket in insertion order, resizing
/// (doubling) whenever `size > capacity * 3/4`, as Java does.
fn hashmap_order<T: Clone>(entries: &[(String, T)]) -> Vec<(String, T)> {
    let mut capacity = 16usize;
    let mut buckets: Vec<Vec<usize>> = vec![Vec::new(); capacity];
    let mut size = 0usize;
    for idx in 0..entries.len() {
        let b = bucket(&entries[idx].0, capacity);
        buckets[b].push(idx);
        size += 1;
        if size > capacity * 3 / 4 {
            let mut next: Vec<Vec<usize>> = vec![Vec::new(); capacity * 2];
            for b in &buckets {
                for &e in b {
                    next[bucket(&entries[e].0, capacity * 2)].push(e);
                }
            }
            buckets = next;
            capacity *= 2;
        }
    }
    let mut out = Vec::with_capacity(entries.len());
    for b in &buckets {
        for &e in b {
            out.push(entries[e].clone());
        }
    }
    out
}

/// The `Param` table of `CustomProjection`: key -> (canonical key, has value).
fn param(key: &str) -> Option<(&'static str, bool)> {
    Some(match key {
        "x_0" => ("x_0", true),
        "y_0" => ("y_0", true),
        "lon_0" => ("lon_0", true),
        "pm" => ("pm", true),
        "k_0" | "k" => ("k_0", true),
        "ellps" => ("ellps", true),
        "a" => ("a", true),
        "es" => ("es", true),
        "rf" => ("rf", true),
        "f" => ("f", true),
        "b" => ("b", true),
        "datum" => ("datum", true),
        "towgs84" => ("towgs84", true),
        "nadgrids" => ("nadgrids", true),
        "proj" => ("proj", true),
        "lat_0" => ("lat_0", true),
        "lat_1" => ("lat_1", true),
        "lat_2" => ("lat_2", true),
        "lat_ts" => ("lat_ts", true),
        "lonc" => ("lonc", true),
        "alpha" => ("alpha", true),
        "gamma" => ("gamma", true),
        "no_off" => ("no_off", false),
        "no_uoff" => ("no_uoff", false),
        "lon_1" => ("lon_1", true),
        "lon_2" => ("lon_2", true),
        "wktext" => ("wktext", false),
        "units" => ("units", true),
        "no_defs" => ("no_defs", false),
        "init" => ("init", true),
        "to_meter" => ("to_meter", true),
        "axis" => ("axis", true),
        "zone" => ("zone", true),
        "south" => ("south", false),
        "vunits" => ("vunits", true),
        "wmssrs" => ("wmssrs", true),
        "bounds" => ("bounds", true),
        _ => return None,
    })
}

/// Java's `String.trim()`: only code points `<= U+0020`.
fn java_trim(s: &str) -> &str {
    s.trim_matches(|c: char| c <= '\u{20}')
}

/// Parses one `+key=value` / `+key` part of a parameter list.
fn parse_part(part: &str) -> Option<(String, Option<String>)> {
    let rest = part.strip_prefix('+')?;
    let key_len = rest
        .bytes()
        .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
        .count();
    if key_len == 0 {
        return None;
    }
    let key = &rest[..key_len];
    let after = &rest[key_len..];
    if after.is_empty() {
        Some((key.to_string(), None))
    } else {
        after
            .strip_prefix('=')
            .map(|v| (key.to_string(), Some(v.to_string())))
    }
}

/// Parses a parameter list into insertion-ordered entries (`None` value for a no-value param).
fn parse_parameter_list_entries(
    pref: &str,
    ignore_unknown_parameter: bool,
) -> Result<Vec<(String, Option<String>)>, String> {
    let trimmed = java_trim(pref);
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    let whitespace = Regex::new(r"\s+").map_err(|_| format!("{PCE}: regex error"))?;
    let mut entries = Vec::new();
    for part in whitespace.split(trimmed) {
        let part = part.map_err(|_| format!("{PCE}: regex error"))?;
        match parse_part(part) {
            Some((mut key, mut value)) => {
                if key == "proj"
                    && value
                        .as_deref()
                        .is_some_and(|v| matches!(v, "longlat" | "latlon" | "latlong"))
                {
                    value = Some("lonlat".to_string());
                }
                match param(&key) {
                    None => {
                        if !ignore_unknown_parameter {
                            return Err(format!("{PCE}: Unknown parameter: ''{key}''."));
                        }
                    }
                    Some((canonical, has_value)) => {
                        if has_value && value.is_none() {
                            return Err(format!("{PCE}: Value expected for parameter ''{key}''."));
                        }
                        if !has_value && value.is_some() {
                            return Err(format!(
                                "{PCE}: No value expected for parameter ''{key}''."
                            ));
                        }
                        key = canonical.to_string();
                        entries.push((key, value));
                    }
                }
            }
            None => {
                if part.starts_with('+') {
                    return Err(format!("{PCE}: Unexpected parameter format (''{part}'')"));
                } else {
                    return Err(format!(
                        "{PCE}: Parameter must begin with a '+' character (found ''{part}'')"
                    ));
                }
            }
        }
    }
    Ok(entries)
}

fn entries_to_value(entries: &[(String, Option<String>)]) -> Value {
    let ordered = hashmap_order(entries);
    let mut map = Map::new();
    for (k, v) in ordered {
        map.insert(k, v.map(Value::String).unwrap_or(Value::Null));
    }
    Value::Object(map)
}

/// Port of `parseParameterList` (`src/org/openstreetmap/josm/data/projection/CustomProjection.java:356`).
pub fn parse_parameter_list(pref: String, ignore_unknown_parameter: bool) -> Result<Value, String> {
    Ok(entries_to_value(&parse_parameter_list_entries(
        &pref,
        ignore_unknown_parameter,
    )?))
}

/// The `inits` table from the EPSG file: `(code, definition)` in file order.
fn epsg_inits() -> &'static Vec<(String, String)> {
    static INITS: OnceLock<Vec<(String, String)>> = OnceLock::new();
    INITS.get_or_init(|| {
        let data = include_str!("data/custom-epsg");
        let mut result = Vec::new();
        for line in data.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some(rest) = line.strip_prefix('<') {
                if let Some(body) = rest.strip_suffix("<>") {
                    if let Some(gt) = body.find('>') {
                        let digits = &body[..gt];
                        let definition = body[gt + 1..].trim().to_string();
                        result.push((format!("EPSG:{digits}"), definition));
                    }
                }
            }
        }
        result
    })
}

fn get_init_definition(code: &str) -> Option<String> {
    let upper = code.to_uppercase();
    epsg_inits()
        .iter()
        .find(|(c, _)| *c == upper)
        .map(|(_, d)| d.clone())
}

/// Port of `getInit` (`src/org/openstreetmap/josm/data/projection/Projections.java:286`).
pub fn get_init(code: String) -> Result<Option<String>, String> {
    Ok(get_init_definition(&code))
}

/// Port of `resolveInits` (`src/org/openstreetmap/josm/data/projection/CustomProjection.java:403`).
pub fn resolve_inits(parameters: Value, ignore_unknown_parameter: bool) -> Result<Value, String> {
    // The input map, as (key, value) in the order the JSON carried it.
    let mut outer: Vec<(String, Option<String>)> = Vec::new();
    if let Value::Object(map) = &parameters {
        for (k, v) in map {
            outer.push((k.clone(), v.as_str().map(str::to_string)));
        }
    }
    let init_key = outer
        .iter()
        .find(|(k, _)| k == "init")
        .and_then(|(_, v)| v.clone());
    let Some(init_key) = init_key else {
        return Ok(parameters);
    };

    let definition = get_init_definition(&init_key)
        .ok_or_else(|| format!("{PCE}: Value ''{init_key}'' for option +init not supported."))?;
    let mut initp = parse_parameter_list_entries(&definition, ignore_unknown_parameter)
        .map_err(|e| format!("{init_key}: {e}"))?;
    // Recursion: an EPSG definition never carries +init, so this is a no-op in practice.
    if initp.iter().any(|(k, _)| k == "init") {
        initp = match resolve_inits(entries_to_value(&initp), ignore_unknown_parameter)? {
            Value::Object(m) => {
                let mut v = Vec::new();
                for (k, val) in m {
                    v.push((k, val.as_str().map(str::to_string)));
                }
                v
            }
            _ => initp,
        };
    }
    // initp.putAll(parameters): update existing keys in place, append new ones.
    for (k, v) in outer {
        if let Some(slot) = initp.iter_mut().find(|(ek, _)| ek == &k) {
            slot.1 = v;
        } else {
            initp.push((k, v));
        }
    }
    Ok(entries_to_value(&initp))
}

const DMS_PATTERN: &str = r#"^(?P<neg1>-)?(?=[0-9])(?:(?P<single>[0-9]+(?:\.[0-9]*)?)|(?:(?P<degree>[0-9]+(?:\.[0-9]*)?)d)?(?:(?P<minutes>[0-9]+(?:\.[0-9]*)?)')?(?:(?P<seconds>[0-9]+(?:\.[0-9]*)?)")?)(?:[NE]|(?P<neg2>[SW]))?$"#;

fn parse_coordinate(angle_str: &str) -> Result<f64, ()> {
    let dms = Regex::new(DMS_PATTERN).map_err(|_| ())?;
    let Some(caps) = dms.captures(angle_str).map_err(|_| ())? else {
        return Err(());
    };
    let mut value = 0.0f64;
    if let Some(single) = caps.name("single") {
        value += single.as_str().parse::<f64>().map_err(|_| ())?;
    }
    if let Some(degree) = caps.name("degree") {
        value += degree.as_str().parse::<f64>().map_err(|_| ())?;
    }
    if let Some(minutes) = caps.name("minutes") {
        value += minutes.as_str().parse::<f64>().map_err(|_| ())? / 60.0;
    }
    if let Some(seconds) = caps.name("seconds") {
        value += seconds.as_str().parse::<f64>().map_err(|_| ())? / 3600.0;
    }
    if caps.name("neg1").is_some() ^ caps.name("neg2").is_some() {
        value = -value;
    }
    Ok(value)
}

/// Port of `parseAngle` (`src/org/openstreetmap/josm/data/projection/CustomProjection.java:660`).
pub fn parse_angle(angle_str: String, parameter_name: String) -> Result<f64, String> {
    parse_coordinate(&angle_str).map_err(|_| {
        format!("{PCE}: Unable to parse value ''{angle_str}'' of parameter ''{parameter_name}'' as coordinate value.")
    })
}

const BASE_PROJECTION_IDS: [&str; 14] = [
    "aea", "aeqd", "cass", "eqc", "laea", "lcc", "lonlat", "merc", "omerc", "somerc", "sinu",
    "stere", "sterea", "tmerc",
];

const ELLIPSOID_IDS: [&str; 27] = [
    "airy",
    "mod_airy",
    "aust_SA",
    "bessel",
    "bess_nam",
    "clrk66",
    "clrk80",
    "clrk80ign",
    "evrst30",
    "evrst48",
    "evrst56",
    "evrst69",
    "evrstSS",
    "fschr60",
    "fschr60m",
    "fschr68",
    "intl",
    "helmert",
    "hough",
    "krass",
    "sphere",
    "walbeck",
    "GRS67",
    "GRS80",
    "WGS66",
    "WGS72",
    "WGS84",
];

const DATUM_IDS: [&str; 9] = [
    "WGS84",
    "NAD83",
    "carthage",
    "GGRS87",
    "hermannskogel",
    "ire65",
    "nzgd49",
    "OSGB36",
    "potsdam",
];

/// The set of nadgrid ids found in any EPSG definition's `+nadgrids` parameter.
fn nadgrid_ids() -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    for (_, definition) in epsg_inits() {
        if let Ok(entries) = parse_parameter_list_entries(definition, true) {
            if let Some((_, Some(nad))) = entries.iter().find(|(k, _)| k == "nadgrids") {
                let nad = nad.strip_prefix('@').unwrap_or(nad);
                if nad != "null" && !ids.iter().any(|x| x == nad) {
                    ids.push(nad.to_string());
                }
            }
        }
    }
    ids
}

/// Port of `getAllProjectionCodes` (`src/org/openstreetmap/josm/data/projection/Projections.java:394`).
pub fn get_all_projection_codes() -> Result<Vec<String>, String> {
    let entries: Vec<(String, Option<String>)> = epsg_inits()
        .iter()
        .map(|(c, _)| (c.clone(), None))
        .collect();
    Ok(hashmap_order(&entries)
        .into_iter()
        .map(|(c, _)| c)
        .collect())
}

/// Port of `getAllBaseProjectionIds` (`src/org/openstreetmap/josm/data/projection/Projections.java:404`).
pub fn get_all_base_projection_ids() -> Result<Vec<String>, String> {
    let entries: Vec<(String, Option<String>)> = BASE_PROJECTION_IDS
        .iter()
        .map(|s| (s.to_string(), None))
        .collect();
    Ok(hashmap_order(&entries)
        .into_iter()
        .map(|(c, _)| c)
        .collect())
}

fn list_keys(mut keys: Vec<&str>) -> String {
    keys.sort_unstable();
    keys.join(", ")
}

/// Port of `listProjs` (`src/org/openstreetmap/josm/data/projection/Projections.java:419`).
pub fn list_projs() -> Result<String, String> {
    Ok(list_keys(BASE_PROJECTION_IDS.to_vec()))
}

/// Port of `listEllipsoids` (`src/org/openstreetmap/josm/data/projection/Projections.java:428`).
pub fn list_ellipsoids() -> Result<String, String> {
    Ok(list_keys(ELLIPSOID_IDS.to_vec()))
}

/// Port of `listDatums` (`src/org/openstreetmap/josm/data/projection/Projections.java:437`).
pub fn list_datums() -> Result<String, String> {
    Ok(list_keys(DATUM_IDS.to_vec()))
}

/// Port of `listNadgrids` (`src/org/openstreetmap/josm/data/projection/Projections.java:446`).
pub fn list_nadgrids() -> Result<String, String> {
    let mut ids = nadgrid_ids();
    ids.sort();
    Ok(ids.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn java_hash_known() {
        assert_eq!(java_hash("a"), 97);
        assert_eq!(java_hash("proj"), 3_449_693);
    }

    #[test]
    fn hashmap_order_matches_java() {
        let entries = vec![
            ("proj".into(), Some("merc".into())),
            ("a".into(), Some("6378137".into())),
            ("b".into(), Some("6378137".into())),
        ];
        let ordered = hashmap_order(&entries);
        assert_eq!(
            ordered.iter().map(|(k, _)| k.as_str()).collect::<Vec<_>>(),
            vec!["a", "b", "proj"]
        );
    }

    #[test]
    fn list_projs_sorted() {
        assert_eq!(
            list_projs().unwrap(),
            "aea, aeqd, cass, eqc, laea, lcc, lonlat, merc, omerc, somerc, sinu, stere, sterea, tmerc"
        );
    }

    #[test]
    fn get_init_case_insensitive() {
        assert_eq!(
            get_init("epsg:4326".into()).unwrap().unwrap(),
            "+proj=lonlat +datum=WGS84 +axis=neu +bounds=-180,-90,180,90"
        );
        assert!(get_init("foo".into()).unwrap().is_none());
    }
}
