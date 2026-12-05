//! The Rust port of `src/org/openstreetmap/josm/tools/date/`.
//!
//! One function: `fromTimestampInMillis`, which formats a millisecond timestamp as Java's
//! `DateTimeFormatter.ISO_OFFSET_DATE_TIME` in UTC. No date crate needed: Howard Hinnant's
//! civil-from-days algorithm reproduces the proleptic Gregorian calendar over the full `i64`
//! range, and the fractional-seconds part reproduces Java's "minimal fraction digits" rule.

#![forbid(unsafe_code)]

/// Formats a year the way Java's `uuuu` (proleptic year) field does: at least 4 digits,
/// zero-padded, with a `-` sign for years before 1 — and with a sign (`+`/`-`) whenever the
/// year's magnitude exceeds four digits.
fn format_year(y: i64) -> String {
    if (-9999..=9999).contains(&y) {
        if y < 0 {
            format!("-{:04}", -y)
        } else {
            format!("{y:04}")
        }
    } else if y < 0 {
        format!("-{}", -y)
    } else {
        format!("+{y}")
    }
}

/// Port of `fromTimestampInMillis` (`src/org/openstreetmap/josm/tools/date/DateUtils.java:180`).
pub fn from_timestamp_in_millis(timestamp: i64) -> Result<String, String> {
    // Days since 1970-01-01 (floor division) and time-of-day.
    let days = timestamp.div_euclid(86_400_000);
    let ms_of_day = timestamp.rem_euclid(86_400_000);

    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097); // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365; // [0, 399]
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let d = doy - (153 * mp + 2) / 5 + 1; // [1, 31]
    let m = if mp < 10 { mp + 3 } else { mp - 9 }; // [1, 12]
    let year = if m <= 2 { y + 1 } else { y };

    let hour = ms_of_day / 3_600_000;
    let min = (ms_of_day / 60_000) % 60;
    let sec = (ms_of_day / 1000) % 60;
    let milli = ms_of_day % 1000;

    let mut out = format!(
        "{}-{:02}-{:02}T{:02}:{:02}:{:02}",
        format_year(year),
        m,
        d,
        hour,
        min,
        sec
    );
    if milli != 0 {
        // Minimal fraction digits: trailing zeros stripped.
        let frac = format!("{milli:03}");
        out.push('.');
        out.push_str(frac.trim_end_matches('0'));
    }
    out.push('Z');
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_values() {
        assert_eq!(from_timestamp_in_millis(0).unwrap(), "1970-01-01T00:00:00Z");
        assert_eq!(
            from_timestamp_in_millis(1).unwrap(),
            "1970-01-01T00:00:00.001Z"
        );
        assert_eq!(
            from_timestamp_in_millis(1500).unwrap(),
            "1970-01-01T00:00:01.5Z"
        );
        assert_eq!(
            from_timestamp_in_millis(1_700_000_000_000).unwrap(),
            "2023-11-14T22:13:20Z"
        );
        assert_eq!(
            from_timestamp_in_millis(-1).unwrap(),
            "1969-12-31T23:59:59.999Z"
        );
        assert_eq!(
            from_timestamp_in_millis(-1000).unwrap(),
            "1969-12-31T23:59:59Z"
        );
    }
}
