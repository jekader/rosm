//! The Rust port of `src/org/openstreetmap/josm/tools/ColorHelper.java`.
//!
//! The two numeric color-channel conversions. Java does both in `float` precision
//! (`255f * val + 0.5f`, `((float) val) / 255f`), so the port computes in `f32` and only
//! widens at the wire boundary.

#![forbid(unsafe_code)]

/// Port of `float2int` (`src/org/openstreetmap/josm/tools/ColorHelper.java:92`).
pub fn float2int(val: f64) -> Result<i64, String> {
    let val = val as f32;
    if val < 0.0 || val > 1.0 {
        return Ok(255);
    }
    Ok((255f32 * val + 0.5f32) as i64)
}

/// Port of `int2float` (`src/org/openstreetmap/josm/tools/ColorHelper.java:106`).
pub fn int2float(val: i64) -> Result<f64, String> {
    if !(0..=255).contains(&val) {
        return Ok(1.0);
    }
    Ok((val as f32 / 255f32) as f64)
}
