//! The Rust port of `src/org/openstreetmap/josm/tools/Geometry.java`.
//!
//! `getNormalizedAngleInDegrees`: an angle in radians as a non-negative number of degrees.

#![forbid(unsafe_code)]

/// Port of `getNormalizedAngleInDegrees` (`src/org/openstreetmap/josm/tools/Geometry.java:959`).
pub fn get_normalized_angle_in_degrees(angle: f64) -> Result<f64, String> {
    Ok((180.0 * angle / std::f64::consts::PI).abs())
}
