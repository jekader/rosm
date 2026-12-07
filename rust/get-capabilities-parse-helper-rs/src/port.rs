//! The Rust port of `src/org/openstreetmap/josm/data/imagery/GetCapabilitiesParseHelper.java`.
//!
//! `crsToCode`: an OGC CRS URN becomes the plain JOSM code (`urn:ogc:def:crs:EPSG:6.6:4326`
//! → `EPSG:4326`), upper-cased the way Java's `toUpperCase(Locale.ENGLISH)` does.

#![forbid(unsafe_code)]

/// Port of `crsToCode` (`src/org/openstreetmap/josm/data/imagery/GetCapabilitiesParseHelper.java:254`).
pub fn crs_to_code(crs_identifier: String) -> Result<String, String> {
    const PREFIX: &str = "urn:ogc:def:crs:";
    let Some(rest) = crs_identifier.strip_prefix(PREFIX) else {
        return Ok(crs_identifier);
    };
    // `replaceFirst("urn:ogc:def:crs:([^:]*)(?::.*)?:(.*)$", "$1:$2")`: the first group runs
    // to the first colon, the second starts after the last one. Without a colon the pattern
    // does not match and the input is left alone.
    let replaced = match (rest.find(':'), rest.rfind(':')) {
        (Some(first), Some(last)) => format!("{}:{}", &rest[..first], &rest[last + 1..]),
        _ => format!("{PREFIX}{rest}"),
    };
    Ok(replaced.to_uppercase())
}
