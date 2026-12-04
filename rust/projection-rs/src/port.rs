//! The Rust port of `src/org/openstreetmap/josm/data/projection/`.
//!
//! Replace each `unimplemented!` with the port of the source function. Return `Err` where
//! the source throws or raises: the caller gets an error there too. After changing a
//! signature, run `rust-anything refresh` to regenerate the bindings. `rust-anything diff` checks
//! behavior against what the source recorded.

#![forbid(unsafe_code)]

/// Port of `parseParameterList` (`src/org/openstreetmap/josm/data/projection/CustomProjection.java:356`).
pub fn parse_parameter_list(
    pref: String,
    ignore_unknown_parameter: bool,
) -> Result<serde_json::Value, String> {
    let _ = (&pref, &ignore_unknown_parameter);
    unimplemented!(
        "port `parseParameterList` from src/org/openstreetmap/josm/data/projection/CustomProjection.java"
    )
}

/// Port of `resolveInits` (`src/org/openstreetmap/josm/data/projection/CustomProjection.java:403`).
pub fn resolve_inits(
    parameters: serde_json::Value,
    ignore_unknown_parameter: bool,
) -> Result<serde_json::Value, String> {
    let _ = (&parameters, &ignore_unknown_parameter);
    unimplemented!(
        "port `resolveInits` from src/org/openstreetmap/josm/data/projection/CustomProjection.java"
    )
}

/// Port of `parseAngle` (`src/org/openstreetmap/josm/data/projection/CustomProjection.java:660`).
pub fn parse_angle(angle_str: String, parameter_name: String) -> Result<f64, String> {
    let _ = (&angle_str, &parameter_name);
    unimplemented!(
        "port `parseAngle` from src/org/openstreetmap/josm/data/projection/CustomProjection.java"
    )
}

/// Port of `getInit` (`src/org/openstreetmap/josm/data/projection/Projections.java:286`).
pub fn get_init(code: String) -> Result<String, String> {
    let _ = &code;
    unimplemented!(
        "port `getInit` from src/org/openstreetmap/josm/data/projection/Projections.java"
    )
}

/// Port of `getAllProjectionCodes` (`src/org/openstreetmap/josm/data/projection/Projections.java:394`).
pub fn get_all_projection_codes() -> Result<Vec<String>, String> {
    unimplemented!(
        "port `getAllProjectionCodes` from src/org/openstreetmap/josm/data/projection/Projections.java"
    )
}

/// Port of `getAllBaseProjectionIds` (`src/org/openstreetmap/josm/data/projection/Projections.java:404`).
pub fn get_all_base_projection_ids() -> Result<Vec<String>, String> {
    unimplemented!(
        "port `getAllBaseProjectionIds` from src/org/openstreetmap/josm/data/projection/Projections.java"
    )
}

/// Port of `listProjs` (`src/org/openstreetmap/josm/data/projection/Projections.java:419`).
pub fn list_projs() -> Result<String, String> {
    unimplemented!(
        "port `listProjs` from src/org/openstreetmap/josm/data/projection/Projections.java"
    )
}

/// Port of `listEllipsoids` (`src/org/openstreetmap/josm/data/projection/Projections.java:428`).
pub fn list_ellipsoids() -> Result<String, String> {
    unimplemented!(
        "port `listEllipsoids` from src/org/openstreetmap/josm/data/projection/Projections.java"
    )
}

/// Port of `listDatums` (`src/org/openstreetmap/josm/data/projection/Projections.java:437`).
pub fn list_datums() -> Result<String, String> {
    unimplemented!(
        "port `listDatums` from src/org/openstreetmap/josm/data/projection/Projections.java"
    )
}

/// Port of `listNadgrids` (`src/org/openstreetmap/josm/data/projection/Projections.java:446`).
pub fn list_nadgrids() -> Result<String, String> {
    unimplemented!(
        "port `listNadgrids` from src/org/openstreetmap/josm/data/projection/Projections.java"
    )
}
