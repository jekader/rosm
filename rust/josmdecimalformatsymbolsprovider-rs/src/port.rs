//! Port of `JosmDecimalFormatSymbolsProvider.parseDouble`: `Double.parseDouble(s.replace(',', '.'))`.
//! The JDK grammar is ASCII-only, hex floats need a `p` exponent, decimals delegate to Rust's
//! correctly-rounded parser once validated, and the input is trimmed of chars `<= ' '`.

#![forbid(unsafe_code)]

/// Port of `parseDouble` (`src/org/openstreetmap/josm/tools/JosmDecimalFormatSymbolsProvider.java:48`).
pub fn parse_double(s: String) -> Result<f64, String> {
    let r = s.replace(',', ".");
    parse_java_double(r.trim_matches(|c: char| c <= ' ')) // String.trim
        .ok_or_else(|| format!("NumberFormatException: For input string: \"{r}\""))
}

fn parse_java_double(t: &str) -> Option<f64> {
    let (neg, rest) = match t.as_bytes().first() {
        Some(b'-') => (true, &t[1..]),
        Some(b'+') => (false, &t[1..]),
        _ => (false, t),
    };
    let v = if rest == "NaN" {
        // The sign of NaN is not kept: Java returns the canonical positive NaN.
        return Some(f64::NAN);
    } else if rest == "Infinity" {
        return Some(if neg {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        });
    } else if rest.starts_with("0x") || rest.starts_with("0X") {
        parse_hex(rest)?
    } else {
        // One optional float suffix, then Rust's parser does the rest; the first char
        // check rejects the names Rust accepts and Java does not (`inf`, `NaN`).
        let d = match rest.as_bytes().last() {
            Some(b'f' | b'F' | b'd' | b'D') => &rest[..rest.len() - 1],
            _ => rest,
        };
        if !matches!(d.as_bytes().first(), Some(b'0'..=b'9' | b'.')) {
            return None;
        }
        d.parse().ok()?
    };
    Some(if neg { -v } else { v })
}

fn hex_digit(c: u8) -> Option<u8> {
    (c as char).to_digit(16).map(|d| d as u8)
}

/// `0x HexDigits [. [HexDigits]] p [Sign] Digits [Suffix]`, at least one hex digit.
fn parse_hex(s: &str) -> Option<f64> {
    let s = match s.as_bytes().last() {
        Some(b'f' | b'F' | b'd' | b'D') => &s[..s.len() - 1],
        _ => s,
    };
    let (sig, pe) = s.split_once(['p', 'P'])?;
    let (int, frac) = sig[2..].split_once('.').unwrap_or((&sig[2..], ""));
    if int.is_empty() && frac.is_empty() {
        return None;
    }
    let (mut mant, mut exp2) = (0u128, 0i64);
    for c in int.bytes() {
        let d = u128::from(hex_digit(c)?);
        if mant <= (u128::MAX - 15) / 16 {
            mant = mant * 16 + d;
        } else {
            // Too many integer digits to keep: each dropped one scales by 16.
            exp2 += 4;
        }
    }
    for c in frac.bytes() {
        let d = u128::from(hex_digit(c)?);
        if mant <= (u128::MAX - 15) / 16 {
            mant = mant * 16 + d;
            exp2 -= 4;
        }
        // A dropped fractional digit is below the kept precision.
    }
    let (neg, ds) = match pe.as_bytes().first() {
        Some(b'-') => (true, &pe[1..]),
        Some(b'+') => (false, &pe[1..]),
        _ => (false, pe),
    };
    if ds.is_empty() || !ds.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let pe = ds.bytes().fold(0i64, |a, c| {
        a.saturating_mul(10).saturating_add(i64::from(c - b'0'))
    });
    let pe = if neg { pe.saturating_neg() } else { pe };
    // `mant as f64` rounds to nearest even; scaling by a power of two is exact except
    // at the ends of the range, where `ldexp` saturates to 0 or Infinity.
    Some(ldexp(mant as f64, exp2.saturating_add(pe)))
}

/// `x * 2^e` for `0 <= x < 2^128`, saturating to 0 or Infinity outside the range.
fn ldexp(x: f64, e: i64) -> f64 {
    let p = |e: i64| f64::from_bits(((1023 + e) as u64) << 52); // 2^e, e in [-1022, 1023]
    if e > 1023 {
        f64::INFINITY
    } else if e < -1203 {
        0.0
    } else if e >= -1022 {
        x * p(e)
    } else {
        x * p(-1022) * p(e + 1022)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spot_checks() {
        let p = |s: &str| parse_double(s.into()).unwrap();
        assert_eq!(p("1,5"), 1.5);
        assert_eq!(p("4.9E-324"), f64::from_bits(1));
        assert_eq!(p("0x.8p1"), 1.0);
        assert_eq!(p("0x1.fffffffffffffp1023"), f64::MAX);
        assert_eq!(p("0x1p2147483648"), f64::INFINITY);
        for s in ["nan", "0x1", ".e3", "1_000", "١٢.٥"] {
            assert!(parse_double(s.into()).is_err(), "{s:?}");
        }
    }
}
