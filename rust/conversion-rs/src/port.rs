//! The Rust port of `src/org/openstreetmap/josm/data/coor/conversion/`.
//!
//! Three functions, bridged because they are `public static` with scalar/string
//! parameters. The traps here are:
//!   - Java `DecimalFormat` (patterns `00`, `00.0`, `00.000`) rounds with
//!     `HALF_EVEN` (banker's) from the shortest round-trip decimal, pads the
//!     integer part to 2 digits, and prints `NaN`/`∞` for non-finite values.
//!     Rust's `f64` `Display` has no such thing, so `decimal_format` below
//!     reimplements it.
//!   - Java regex `\d` is ASCII-only, and `LatLonParser`'s DMS pattern has a
//!     look-ahead, so it is spelled `[0-9]` here and matched with `fancy-regex`.

#![forbid(unsafe_code)]

use fancy_regex::Regex;

/// The `P_DMS` pattern of `LatLonParser`, with Java's ASCII `\d` written `[0-9]`.
const DMS_PATTERN: &str = r#"^(?P<neg1>-)?(?=[0-9])(?:(?P<single>[0-9]+(?:\.[0-9]*)?)|(?:(?P<degree>[0-9]+(?:\.[0-9]*)?)d)?(?:(?P<minutes>[0-9]+(?:\.[0-9]*)?)')?(?:(?P<seconds>[0-9]+(?:\.[0-9]*)?)")?)(?:[NE]|(?P<neg2>[SW]))?$"#;

/// Replicates Java `DecimalFormat` for a fixed pattern of `min_int` integer digits
/// and exactly `frac` fraction digits: `HALF_EVEN` rounding, no grouping, no
/// exponent, `NaN`/`∞` for non-finite values.
///
/// Java's `DecimalFormat.format(double)` takes the shortest round-trip decimal
/// (the same digits Rust's `Display` produces, just always expanded) and rounds
/// it to `frac` digits, ties to even.
fn decimal_format(value: f64, min_int: usize, frac: usize) -> String {
    if value.is_nan() {
        return "NaN".to_string();
    }
    if value.is_infinite() {
        return if value > 0.0 {
            "\u{221E}".to_string()
        } else {
            "-\u{221E}".to_string()
        };
    }

    let s = format!("{}", value);
    let (int_part, frac_part) = match s.split_once('.') {
        Some((i, f)) => (i, f),
        None => (s.as_str(), ""),
    };
    let mut int_digits: Vec<u8> = int_part.bytes().map(|b| b - b'0').collect();
    let mut frac_digits: Vec<u8> = frac_part.bytes().map(|b| b - b'0').collect();

    if frac_digits.len() > frac {
        let round_digit = frac_digits[frac];
        let has_trailing = frac_digits[frac + 1..].iter().any(|&d| d != 0);
        let last_kept_odd = frac > 0 && frac_digits[frac - 1] % 2 == 1;
        let round_up = round_digit > 5 || (round_digit == 5 && (has_trailing || last_kept_odd));
        frac_digits.truncate(frac);
        if round_up {
            // Increment the last kept digit, carrying left into the integer part.
            let mut i = frac as isize - 1;
            loop {
                if i >= 0 {
                    let idx = i as usize;
                    if frac_digits[idx] == 9 {
                        frac_digits[idx] = 0;
                        i -= 1;
                    } else {
                        frac_digits[idx] += 1;
                        break;
                    }
                } else {
                    let mut j = int_digits.len() as isize - 1;
                    loop {
                        if j >= 0 {
                            let idx = j as usize;
                            if int_digits[idx] == 9 {
                                int_digits[idx] = 0;
                                j -= 1;
                            } else {
                                int_digits[idx] += 1;
                                break;
                            }
                        } else {
                            int_digits.insert(0, 1);
                            break;
                        }
                    }
                    break;
                }
            }
        }
    } else {
        frac_digits.resize(frac, 0);
    }

    let int_str: String = int_digits.iter().map(|&d| (b'0' + d) as char).collect();
    let int_str = if int_str.len() < min_int {
        format!("{}{}", "0".repeat(min_int - int_str.len()), int_str)
    } else {
        int_str
    };
    let frac_str: String = frac_digits.iter().map(|&d| (b'0' + d) as char).collect();
    format!("{int_str}.{frac_str}")
}

/// Java `DecimalFormat("00")` on an integer: minimum 2 digits, zero-padded.
fn format_2_int(n: i64) -> String {
    format!("{n:02}")
}

/// Parses a decimal string the DMS pattern admits; both Java and Rust parse it to the same `f64`.
fn parse_f64(s: &str) -> Result<f64, String> {
    s.parse::<f64>()
        .map_err(|_| "NumberFormatException: For input string".to_string())
}

/// Port of `degreesMinutesSeconds` (`src/org/openstreetmap/josm/data/coor/conversion/DMSCoordinateFormat.java:48`).
pub fn degrees_minutes_seconds(p_coordinate: f64) -> Result<String, String> {
    let t_abs_coord = p_coordinate.abs();
    let t_degree = t_abs_coord as i32;
    let t_tmp_minutes = (t_abs_coord - t_degree as f64) * 60.0;
    let t_minutes = t_tmp_minutes as i32;
    let t_seconds = (t_tmp_minutes - t_minutes as f64) * 60.0;

    let mut s_degrees = t_degree.to_string();
    let mut s_minutes = format_2_int(t_minutes as i64);
    let mut s_seconds = decimal_format(t_seconds, 2, 1);

    // DMS60 = "60.0", DMS00 = "00.0"
    if s_seconds == decimal_format(60.0, 2, 1) {
        s_seconds = decimal_format(0.0, 2, 1);
        s_minutes = format_2_int(t_minutes as i64 + 1);
    }
    if s_minutes == "60" {
        s_minutes = "00".to_string();
        s_degrees = t_degree.wrapping_add(1).to_string();
    }

    Ok(format!("{s_degrees}\u{00B0}{s_minutes}'{s_seconds}\""))
}

/// Port of `parseCoordinate` (`src/org/openstreetmap/josm/data/coor/conversion/LatLonParser.java:210`).
pub fn parse_coordinate(angle_str: String) -> Result<f64, String> {
    let dms = Regex::new(DMS_PATTERN)
        .map_err(|_| "IllegalArgumentException: invalid coordinate pattern".to_string())?;
    let Some(caps) = dms
        .captures(&angle_str)
        .map_err(|_| "IllegalArgumentException: invalid coordinate".to_string())?
    else {
        return Err(format!(
            "IllegalArgumentException: Unable to parse as coordinate value: '{angle_str}'"
        ));
    };

    let mut value = 0.0f64;
    if let Some(single) = caps.name("single") {
        value += parse_f64(single.as_str())?;
    }
    if let Some(degree) = caps.name("degree") {
        value += parse_f64(degree.as_str())?;
    }
    if let Some(minutes) = caps.name("minutes") {
        value += parse_f64(minutes.as_str())? / 60.0;
    }
    if let Some(seconds) = caps.name("seconds") {
        value += parse_f64(seconds.as_str())? / 3600.0;
    }
    if caps.name("neg1").is_some() ^ caps.name("neg2").is_some() {
        value = -value;
    }
    Ok(value)
}

/// Port of `degreesMinutes` (`src/org/openstreetmap/josm/data/coor/conversion/NauticalCoordinateFormat.java:46`).
pub fn degrees_minutes(p_coordinate: f64) -> Result<String, String> {
    let t_abs_coord = p_coordinate.abs();
    let t_degree = t_abs_coord as i32;
    let t_minutes = (t_abs_coord - t_degree as f64) * 60.0;

    let mut s_degrees = t_degree.to_string();
    let mut s_minutes = decimal_format(t_minutes, 2, 3);

    // DM60 = "60.000", DM00 = "00.000"
    if s_minutes == decimal_format(60.0, 2, 3) {
        s_minutes = decimal_format(0.0, 2, 3);
        s_degrees = t_degree.wrapping_add(1).to_string();
    }

    Ok(format!("{s_degrees}\u{00B0}{s_minutes}'"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dms_basic() {
        assert_eq!(
            degrees_minutes_seconds(50.568_571_6),
            Ok("50\u{00B0}34'06.9\"".to_string())
        );
        assert_eq!(
            degrees_minutes_seconds(-1.5),
            Ok("1\u{00B0}30'00.0\"".to_string())
        );
        assert_eq!(
            degrees_minutes_seconds(0.0),
            Ok("0\u{00B0}00'00.0\"".to_string())
        );
    }

    #[test]
    fn dms_rollover() {
        // 49.999999999 rounds seconds up to 60.0, minutes to 60, degree to 50.
        assert_eq!(
            degrees_minutes_seconds(49.999_999_999),
            Ok("50\u{00B0}00'00.0\"".to_string())
        );
    }

    #[test]
    fn nautical_basic() {
        assert_eq!(
            degrees_minutes(50.568_571_6),
            Ok("50\u{00B0}34.114'".to_string())
        );
        assert_eq!(degrees_minutes(0.0), Ok("0\u{00B0}00.000'".to_string()));
    }

    #[test]
    fn parse_coordinate_forms() {
        assert_eq!(parse_coordinate("50".to_string()), Ok(50.0));
        assert_eq!(parse_coordinate("11.232274".to_string()), Ok(11.232_274));
        assert_eq!(
            parse_coordinate("50d10'3\"W".to_string()),
            Ok(-(50.0 + 10.0 / 60.0 + 3.0 / 3600.0))
        );
        assert_eq!(parse_coordinate("-1.1".to_string()), Ok(-1.1));
        assert!(parse_coordinate("garbage".to_string()).is_err());
    }

    #[test]
    fn decimal_format_half_even() {
        assert_eq!(decimal_format(0.05, 2, 1), "00.0"); // tie -> even
        assert_eq!(decimal_format(0.15, 2, 1), "00.2"); // tie -> even
        assert_eq!(decimal_format(59.96, 2, 1), "60.0"); // carry
        assert_eq!(decimal_format(60.0, 2, 3), "60.000");
    }
}
