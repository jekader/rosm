//! The Rust port of `src/org/openstreetmap/josm/data/validation/tests/ConditionalKeys.java`.
//!
//! The four static key-part predicates used by the conditional-key validator.

#![forbid(unsafe_code)]

const RESTRICTION_TYPES: &[&str] = &[
    "oneway",
    "toll",
    "noexit",
    "maxspeed",
    "minspeed",
    "maxstay",
    "maxweight",
    "maxaxleload",
    "maxheight",
    "maxwidth",
    "maxlength",
    "overtaking",
    "maxgcweight",
    "maxgcweightrating",
    "fee",
    "restriction",
    "interval",
    "duration",
    "dog",
    "maxweightrating",
];

const RESTRICTION_VALUES: &[&str] = &[
    "yes",
    "official",
    "designated",
    "destination",
    "delivery",
    "customers",
    "permissive",
    "private",
    "agricultural",
    "forestry",
    "no",
    "permit",
];

const TRANSPORT_MODES: &[&str] = &[
    "access",
    "foot",
    "ski",
    "inline_skates",
    "ice_skates",
    "horse",
    "vehicle",
    "bicycle",
    "carriage",
    "trailer",
    "caravan",
    "motor_vehicle",
    "motorcycle",
    "moped",
    "mofa",
    "motorcar",
    "motorhome",
    "psv",
    "bus",
    "taxi",
    "tourist_bus",
    "goods",
    "hgv",
    "agricultural",
    "atv",
    "snowmobile",
    "hgv_articulated",
    "ski:nordic",
    "ski:alpine",
    "ski:telemark",
    "coach",
    "golf_cart",
];

fn contains(haystack: &[&str], needle: &str) -> bool {
    haystack.contains(&needle)
}

/// Port of `isRestrictionType` (`ConditionalKeys.java:64`).
pub fn is_restriction_type(part: String) -> Result<bool, String> {
    Ok(contains(RESTRICTION_TYPES, &part))
}

/// Port of `isRestrictionValue` (`ConditionalKeys.java:73`).
pub fn is_restriction_value(part: String) -> Result<bool, String> {
    Ok(contains(RESTRICTION_VALUES, &part))
}

/// Port of `isTransportationMode` (`ConditionalKeys.java:83`).
pub fn is_transportation_mode(part: String) -> Result<bool, String> {
    Ok(contains(TRANSPORT_MODES, &part))
}

/// Port of `isDirection` (`ConditionalKeys.java:92`).
pub fn is_direction(part: String) -> Result<bool, String> {
    Ok(part == "forward" || part == "backward")
}
