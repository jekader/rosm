//! The Rust port of `src/org/openstreetmap/josm/data/coor/`.
//!
//! Faithful port of the seven `public static` functions the bridge took from
//! `LatLon` and `QuadTiling`. None of these throws in Java, so every function
//! returns `Ok(..)`. The only cross-language traps here are:
//!   - Java `Math.round` rounds ties toward positive infinity (i.e. `floor(x + 0.5)`),
//!     not Rust's `f64::round` (half away from zero).
//!   - Java `int`/`long` casts and `%`/`/` semantics, reproduced with saturating
//!     `as` casts and the same integer division.

#![forbid(unsafe_code)]

/// Java's `Math.round(double)`: ties toward positive infinity, NaN -> 0,
/// saturating to the `long` range.
///
/// `Long.MIN_VALUE` is exactly `-2^63`; `Long.MAX_VALUE` (2^63 - 1) rounds to
/// `2^63` when converted back to `double`, so both saturation bounds are `±2^63`.
fn java_math_round(x: f64) -> f64 {
    if x.is_nan() {
        return 0.0;
    }
    let r = (x + 0.5).floor();
    const TWO63: f64 = 9_223_372_036_854_775_808.0; // 2^63, exactly representable
    if r >= TWO63 {
        return TWO63;
    }
    if r <= -TWO63 {
        return -TWO63;
    }
    r
}

/// Port of `isValidLat` (`src/org/openstreetmap/josm/data/coor/LatLon.java:77`).
pub fn is_valid_lat(lat: f64) -> Result<bool, String> {
    Ok((-90.0..=90.0).contains(&lat))
}

/// Port of `isValidLon` (`src/org/openstreetmap/josm/data/coor/LatLon.java:87`).
pub fn is_valid_lon(lon: f64) -> Result<bool, String> {
    Ok((-180.0..=180.0).contains(&lon))
}

/// Port of `normalizeLon` (`src/org/openstreetmap/josm/data/coor/LatLon.java:97`).
///
/// Java's `double % 360.0` is IEEE fmod (sign of the dividend), identical to
/// Rust's `f64 % f64`.
pub fn normalize_lon(lon: f64) -> Result<f64, String> {
    if (-180.0..=180.0).contains(&lon) {
        return Ok(lon);
    }
    let lon = lon % 360.0;
    if lon > 180.0 {
        Ok(lon - 360.0)
    } else if lon < -180.0 {
        Ok(lon + 360.0)
    } else {
        Ok(lon)
    }
}

/// Port of `toIntervalLat` (`src/org/openstreetmap/josm/data/coor/LatLon.java:125`).
///
/// Java: `Utils.clamp(value, -90, 90)` = `value < -90 ? -90 : Math.min(value, 90)`.
/// Rust `f64::clamp` matches it for all inputs including NaN (both return NaN)
/// and -0.0.
pub fn to_interval_lat(value: f64) -> Result<f64, String> {
    Ok(value.clamp(-90.0, 90.0))
}

/// Port of `toIntervalLon` (`src/org/openstreetmap/josm/data/coor/LatLon.java:135`).
///
/// `int n = (int) (value + Math.signum(value)*180.0) / 360;` — the `(int)` cast
/// (saturating, NaN -> 0) applies before the integer `/ 360`, both reproduced
/// with `as i32` and `i32 / 360` (truncating toward zero).
pub fn to_interval_lon(value: f64) -> Result<f64, String> {
    if is_valid_lon(value)? {
        return Ok(value);
    }
    let n: i32 = (value + value.signum() * 180.0) as i32 / 360;
    Ok(value - (n as f64) * 360.0)
}

/// Port of `roundToOsmPrecision` (`src/org/openstreetmap/josm/data/coor/LatLon.java:259`).
///
/// `Math.round(value * 1e7) / 1e7`, with `Math.round` = `floor(x + 0.5)` and
/// `long`-range saturation.
pub fn round_to_osm_precision(value: f64) -> Result<f64, String> {
    Ok(java_math_round(value * 1e7) / 1e7)
}

/// Port of `index` (`src/org/openstreetmap/josm/data/coor/QuadTiling.java:109`).
///
/// `NR_LEVELS` is 24 and `WORLD_PARTS` is `1 << 24` = 16777216. The shift
/// `NR_LEVELS - level - 1` is computed in 32-bit `int` (wrapping), and Java's
/// `long >> int` masks the shift to the low 6 bits (`& 63`). The `(byte)` result
/// is always 0..3, returned widened to `i64` as the bridge maps it.
pub fn index(lat: f64, lon: f64, level: i64) -> Result<i64, String> {
    const NR_LEVELS: i32 = 24;
    const WORLD_PARTS: f64 = 16_777_216.0; // 1 << 24

    // Utils.equalsEpsilon(ret, WORLD_PARTS) = |ret - WORLD_PARTS| <= 1e-11
    fn lon2x(lon: f64) -> i64 {
        let mut ret = ((lon + 180.0) * WORLD_PARTS / 360.0) as i64;
        if (ret as f64 - WORLD_PARTS).abs() <= 1e-11 {
            ret -= 1;
        }
        ret
    }
    fn lat2y(lat: f64) -> i64 {
        let mut ret = ((lat + 90.0) * WORLD_PARTS / 180.0) as i64;
        if (ret as f64 - WORLD_PARTS).abs() <= 1e-11 {
            ret -= 1;
        }
        ret
    }

    let x = lon2x(lon);
    let y = lat2y(lat);
    let shift = NR_LEVELS.wrapping_sub(level as i32).wrapping_sub(1);
    let s = (shift & 63) as u32;
    Ok(((x >> s) & 1) * 2 + ((y >> s) & 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lat_lon_validity() {
        assert_eq!(is_valid_lat(-90.0), Ok(true));
        assert_eq!(is_valid_lat(90.0), Ok(true));
        assert_eq!(is_valid_lat(90.0001), Ok(false));
        assert_eq!(is_valid_lat(f64::NAN), Ok(false));
        assert_eq!(is_valid_lon(-180.0), Ok(true));
        assert_eq!(is_valid_lon(180.0), Ok(true));
        assert_eq!(is_valid_lon(180.1), Ok(false));
    }

    #[test]
    fn normalize_lon_wraps() {
        assert_eq!(normalize_lon(0.0), Ok(0.0));
        assert_eq!(normalize_lon(180.0), Ok(180.0));
        assert_eq!(normalize_lon(-180.0), Ok(-180.0));
        assert_eq!(normalize_lon(181.0), Ok(-179.0));
        assert_eq!(normalize_lon(-181.0), Ok(179.0));
        assert_eq!(normalize_lon(540.0), Ok(180.0));
        assert_eq!(normalize_lon(-540.0), Ok(-180.0));
    }

    #[test]
    fn interval_lon_uses_integer_division() {
        assert_eq!(to_interval_lon(181.0), Ok(-179.0));
        assert_eq!(to_interval_lon(-181.0), Ok(179.0));
        assert_eq!(to_interval_lon(540.0), Ok(-180.0));
        assert_eq!(to_interval_lon(10.0), Ok(10.0));
    }

    #[test]
    fn round_to_osm_precision_half_up() {
        // Math.round ties toward positive infinity: -0.5 -> -0.0 -> 0.0
        assert_eq!(round_to_osm_precision(1.234_567_89), Ok(1.234_567_9));
        assert_eq!(round_to_osm_precision(0.0), Ok(0.0));
        assert_eq!(round_to_osm_precision(-2.5e-7), Ok(-2.0e-7));
    }

    #[test]
    fn quad_index_known_values() {
        assert_eq!(index(0.0, 0.0, 0), Ok(3));
        assert_eq!(index(0.0, 0.0, 23), Ok(0));
        assert_eq!(index(90.0, 180.0, 0), Ok(3));
        assert_eq!(index(-90.0, -180.0, 0), Ok(0));
    }
}
