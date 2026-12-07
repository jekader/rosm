//! The Rust port of `src/org/openstreetmap/josm/gui/mappaint/mapcss/Functions.java`.
//!
//! The 34 bridgeable MapCSS expression functions: arithmetic, string helpers, unit
//! parsing and the scalar conversions. `split` stays in Java: its empty separator
//! splits UTF-16 surrogate halves, which a Rust string cannot represent.

#![forbid(unsafe_code)]

use std::collections::HashSet;

// ---------------------------------------------------------------------------------------
// Java character helpers
// ---------------------------------------------------------------------------------------

/// Java `Character.isSpaceChar`: Unicode categories Zs, Zl and Zp.
fn is_space_char(c: char) -> bool {
    matches!(
        c,
        '\u{0020}' | '\u{00A0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200A}' | '\u{2028}' | '\u{2029}' | '\u{202F}' | '\u{205F}' | '\u{3000}'
    )
}

/// Java `Character.isWhitespace`: space separators except the three non-breaking ones,
/// plus the ASCII control whitespace.
fn java_is_whitespace(c: char) -> bool {
    match c {
        '\t' | '\n' | '\u{000B}' | '\u{000C}' | '\r' | '\u{001C}'..='\u{001F}' => true,
        _ => is_space_char(c) && !matches!(c, '\u{00A0}' | '\u{2007}' | '\u{202F}'),
    }
}

/// `Utils.isStrippedChar` with no extra skip characters.
fn is_stripped_char(c: char) -> bool {
    java_is_whitespace(c) || is_space_char(c) || matches!(c, '\u{FEFF}' | '\u{200B}')
}

/// UTF-16 comparison key, the order Java strings sort in.
fn utf16_key(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

/// Java `String.toLowerCase(Locale.ENGLISH)`, including the final-sigma rule.
fn java_lower(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let cased = |c: char| c.is_uppercase() || c.is_lowercase();
    // Case_Ignorable approximation: a mark, format or punctuation character carries no case.
    let ignorable = |c: char| !cased(c) && !c.is_whitespace() && !c.is_ascii_digit();
    let mut out = String::with_capacity(s.len());
    for (i, &c) in chars.iter().enumerate() {
        if c == '\u{03A3}' {
            let mut j = i;
            let mut preceded = false;
            while j > 0 {
                j -= 1;
                if ignorable(chars[j]) {
                    continue;
                }
                preceded = cased(chars[j]);
                break;
            }
            let mut k = i + 1;
            let mut followed = false;
            while k < chars.len() {
                if ignorable(chars[k]) {
                    k += 1;
                    continue;
                }
                followed = cased(chars[k]);
                break;
            }
            out.push(if preceded && !followed {
                '\u{03C2}'
            } else {
                '\u{03C3}'
            });
        } else {
            out.extend(c.to_lowercase());
        }
    }
    out
}

/// Java `Character.toLowerCase(char)`: the simple mapping, first char of the full one.
fn simple_lower(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

/// Java `Character.toTitleCase(char)`: the simple title mapping.
fn simple_title(c: char) -> char {
    match c {
        // UnicodeData gives U+00DF no title mapping, while its full uppercase is "SS".
        '\u{00DF}' => c,
        // Titlecase digraphs map within their three-char group to the titlecase member.
        '\u{01C4}'..='\u{01C6}' => '\u{01C5}',
        '\u{01C7}'..='\u{01C9}' => '\u{01C8}',
        '\u{01CA}'..='\u{01CC}' => '\u{01CB}',
        '\u{01F1}'..='\u{01F3}' => '\u{01F2}',
        _ => c.to_uppercase().next().unwrap_or(c),
    }
}

/// Java `String.equalsIgnoreCase`.
fn java_equals_ignore_case(a: &str, b: &str) -> bool {
    let mut x = a.chars();
    let mut y = b.chars();
    loop {
        match (x.next(), y.next()) {
            (None, None) => return true,
            (Some(c1), Some(c2)) => {
                if c1 != c2
                    && simple_lower(c1) != simple_lower(c2)
                    && c1.to_uppercase().next() != c2.to_uppercase().next()
                {
                    return false;
                }
            }
            _ => return false,
        }
    }
}

/// `Utils.deAccent` without the NFD step: remove the Combining Diacritical Marks block.
fn de_accent(s: &str) -> String {
    s.chars()
        .filter(|c| !('\u{0300}'..='\u{036F}').contains(c))
        .collect()
}

/// Levenshtein distance over UTF-16 code units, as Java's `String.charAt` sees the strings.
fn levenshtein_utf16(s: &str, t: &str) -> usize {
    let s: Vec<u16> = s.encode_utf16().collect();
    let t: Vec<u16> = t.encode_utf16().collect();
    if s.is_empty() {
        return t.len();
    }
    if t.is_empty() {
        return s.len();
    }
    let mut prev: Vec<usize> = (0..=t.len()).collect();
    let mut cur = vec![0usize; t.len() + 1];
    for (i, si) in s.iter().enumerate() {
        cur[0] = i + 1;
        for (j, tj) in t.iter().enumerate() {
            let cost = usize::from(si != tj);
            cur[j + 1] = (prev[j + 1] + 1).min(cur[j] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[t.len()]
}

// ---------------------------------------------------------------------------------------
// Java number parsing and formatting
// ---------------------------------------------------------------------------------------

fn java_trim(s: &str) -> &str {
    s.trim_matches(|c: char| c <= ' ')
}

fn number_format_error<T>(value: &str) -> Result<T, String> {
    Err(format!(
        "NumberFormatException: For input string: \"{value}\""
    ))
}

/// `Long.parseLong` (radix 10).
fn java_parse_long(value: &str) -> Result<i64, String> {
    value
        .parse::<i64>()
        .map_err(|_| format!("NumberFormatException: For input string: \"{value}\""))
}

/// `Integer.parseInt` (radix 10).
fn java_parse_int(value: &str) -> Result<i32, String> {
    value
        .parse::<i32>()
        .map_err(|_| format!("NumberFormatException: For input string: \"{value}\""))
}

/// `Short.parseShort` (radix 10).
fn java_parse_short(value: &str) -> Result<i16, String> {
    value
        .parse::<i16>()
        .map_err(|_| format!("NumberFormatException: For input string: \"{value}\""))
}

/// `Byte.parseByte` (radix 10).
fn java_parse_byte(value: &str) -> Result<i8, String> {
    value
        .parse::<i8>()
        .map_err(|_| format!("NumberFormatException: For input string: \"{value}\""))
}

fn take_decimal(body: &str) -> Option<usize> {
    let b = body.as_bytes();
    let mut i = 0;
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
    }
    let mut digits = i;
    if i < b.len() && b[i] == b'.' {
        i += 1;
        let frac_start = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        digits += i - frac_start;
    }
    if digits == 0 {
        return None;
    }
    if i < b.len() && (b[i] == b'e' || b[i] == b'E') {
        i += 1;
        if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
            i += 1;
        }
        let exp_start = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        if i == exp_start {
            return None;
        }
    }
    Some(i)
}

fn java_parse_hex(body: &str) -> Option<f64> {
    let b = body.as_bytes();
    let mut i = 2; // 0x
    let mut mantissa = 0.0f64;
    let mut any = false;
    while i < b.len() && b[i].is_ascii_hexdigit() {
        mantissa = mantissa * 16.0 + f64::from((b[i] as char).to_digit(16)?);
        any = true;
        i += 1;
    }
    if i < b.len() && b[i] == b'.' {
        i += 1;
        let mut scale = 1.0 / 16.0;
        while i < b.len() && b[i].is_ascii_hexdigit() {
            mantissa += f64::from((b[i] as char).to_digit(16)?) * scale;
            scale /= 16.0;
            any = true;
            i += 1;
        }
    }
    if !any {
        return None;
    }
    let mut exp = 0i32;
    if i < b.len() && (b[i] == b'p' || b[i] == b'P') {
        i += 1;
        let mut sign = 1;
        if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
            if b[i] == b'-' {
                sign = -1;
            }
            i += 1;
        }
        let start = i;
        let mut e = 0i32;
        while i < b.len() && b[i].is_ascii_digit() {
            e = e.saturating_mul(10).saturating_add(i32::from(b[i] - b'0'));
            i += 1;
        }
        if i == start {
            return None;
        }
        exp = sign * e;
    }
    if i != b.len() {
        return None;
    }
    Some(mantissa * 2f64.powi(exp))
}

/// `Double.parseDouble`.
fn java_parse_double(value: &str) -> Result<f64, String> {
    let s = java_trim(value);
    if s.is_empty() {
        return number_format_error(value);
    }
    let (sign, rest) = match s.as_bytes()[0] {
        b'+' => (1.0, &s[1..]),
        b'-' => (-1.0, &s[1..]),
        _ => (1.0, s),
    };
    if rest == "NaN" && sign == 1.0 {
        return Ok(f64::NAN);
    }
    if rest == "Infinity" {
        return Ok(sign * f64::INFINITY);
    }
    let body =
        if rest.len() > 1 && matches!(rest.as_bytes()[rest.len() - 1], b'f' | b'F' | b'd' | b'D') {
            &rest[..rest.len() - 1]
        } else {
            rest
        };
    if let Some(hex) = body.strip_prefix("0x").or_else(|| body.strip_prefix("0X")) {
        return java_parse_hex(&format!("0x{hex}"))
            .map_or_else(|| number_format_error(value), |v| Ok(sign * v));
    }
    match take_decimal(body) {
        Some(n) if n == body.len() => body
            .parse::<f64>()
            .map(|v| sign * v)
            .map_err(|_| format!("NumberFormatException: For input string: \"{value}\"")),
        _ => number_format_error(value),
    }
}

/// `Double.toString`.
fn java_double_to_string(x: f64) -> String {
    if x.is_nan() {
        return "NaN".to_string();
    }
    if x.is_infinite() {
        return if x > 0.0 { "Infinity" } else { "-Infinity" }.to_string();
    }
    if x == 0.0 {
        return if x.is_sign_negative() { "-0.0" } else { "0.0" }.to_string();
    }
    let negative = x < 0.0;
    let a = x.abs();
    let repr = format!("{a:e}"); // shortest round-trip digits, e.g. "3.048e-1"
    let (mant, exp) = repr
        .split_once('e')
        .expect("LowerExp always has an exponent");
    let exp: i32 = exp.parse().expect("LowerExp writes an integer exponent");
    let digits: String = mant.chars().filter(|c| *c != '.').collect();
    let mut out = String::new();
    if negative {
        out.push('-');
    }
    if (1e-3..1e7).contains(&a) {
        if exp >= 0 {
            let int_len = exp as usize + 1;
            if digits.len() <= int_len {
                out.push_str(&digits);
                for _ in digits.len()..int_len {
                    out.push('0');
                }
                out.push_str(".0");
            } else {
                out.push_str(&digits[..int_len]);
                out.push('.');
                out.push_str(&digits[int_len..]);
            }
        } else {
            out.push_str("0.");
            for _ in 0..(-exp - 1) {
                out.push('0');
            }
            out.push_str(&digits);
        }
    } else {
        out.push_str(&digits[..1]);
        out.push('.');
        if digits.len() > 1 {
            out.push_str(&digits[1..]);
        } else {
            out.push('0');
        }
        out.push('E');
        out.push_str(&exp.to_string());
    }
    out
}

/// `Utils.unitToMeter`.
fn unit_to_meter(input: &str) -> Result<f64, String> {
    let s = input.replace(' ', "").replace(',', ".");
    if let Some((num, unit)) = parse_length1(&s) {
        let factor = match unit {
            None => 1.0,
            Some("cm") => 0.01,
            Some("mm") => 0.001,
            Some("m") => 1.0,
            Some("km") => 1000.0,
            Some("nmi") => 1852.0,
            Some("mi") => 1609.344,
            Some("ft") | Some("'") => 0.3048,
            Some("in") | Some("\"") => 0.0254,
            Some(other) => {
                return Err(format!(
                    "IllegalArgumentException: Invalid length unit: {other}"
                ));
            }
        };
        return Ok(num * factor);
    }
    if let Some((negative, feet, inches)) = parse_length2(&s) {
        return Ok((feet * 0.3048 + inches * 0.0254) * if negative { -1.0 } else { 1.0 });
    }
    Err(format!(
        "IllegalArgumentException: Invalid length value: {s}"
    ))
}

fn take_unsigned_number(s: &str) -> Option<(&str, &str)> {
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
    }
    if i == 0 {
        return None;
    }
    if i < b.len() && b[i] == b'.' {
        let dot = i;
        i += 1;
        let start = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        if i == start {
            return Some((&s[..dot], &s[dot..]));
        }
    }
    Some((&s[..i], &s[i..]))
}

fn parse_length1(s: &str) -> Option<(f64, Option<&str>)> {
    let (sign, rest) = if let Some(r) = s.strip_prefix('-') {
        (-1.0, r)
    } else {
        (1.0, s)
    };
    let (num, rest) = take_unsigned_number(rest)?;
    if !rest.is_empty()
        && !matches!(
            rest,
            "cm" | "mi" | "mm" | "m" | "ft" | "km" | "nmi" | "in" | "'" | "\""
        )
    {
        return None;
    }
    let unit = if rest.is_empty() { None } else { Some(rest) };
    Some((sign * num.parse::<f64>().ok()?, unit))
}

fn parse_length2(s: &str) -> Option<(bool, f64, f64)> {
    let (negative, rest) = if let Some(r) = s.strip_prefix('-') {
        (true, r)
    } else {
        (false, s)
    };
    let (feet, rest) = take_unsigned_number(rest)?;
    let rest = rest
        .strip_prefix("ft")
        .or_else(|| rest.strip_prefix('\''))?;
    let (inches, rest) = take_unsigned_number(rest)?;
    if !rest.is_empty() && !matches!(rest, "in" | "\"") {
        return None;
    }
    Some((
        negative,
        feet.parse::<f64>().ok()?,
        inches.parse::<f64>().ok()?,
    ))
}

// ---------------------------------------------------------------------------------------
// Ported exports
// ---------------------------------------------------------------------------------------

/// Port of `plus` (`Functions.java:85`).
pub fn plus(a: f64, b: f64) -> Result<f64, String> {
    Ok(a + b)
}

/// Port of `minus` (`Functions.java:95`).
pub fn minus(a: f64, b: f64) -> Result<f64, String> {
    Ok(a - b)
}

/// Port of `times` (`Functions.java:105`).
pub fn times(a: f64, b: f64) -> Result<f64, String> {
    Ok(a * b)
}

/// Port of `divided_by` (`Functions.java:115`).
pub fn divided_by(a: f64, b: f64) -> Result<f64, String> {
    Ok(a / b)
}

/// Port of `mod` (`Functions.java:125`); the original takes `float`.
pub fn r#mod(a: f64, b: f64) -> Result<f64, String> {
    Ok(f64::from((a as f32) % (b as f32)))
}

/// Port of `join_list` (`Functions.java:333`).
pub fn join_list(separator: String, values: Vec<String>) -> Result<String, String> {
    Ok(values.join(&separator))
}

/// Port of `sort_list` (`Functions.java:664`); sorts in place like `Collections.sort`.
// The bridge's wire hands the argument as `&mut Vec` to write the mutated list back.
#[allow(clippy::ptr_arg)]
pub fn sort_list(sortables: &mut Vec<String>) -> Result<Vec<String>, String> {
    sortables.sort_by_cached_key(|s| utf16_key(s));
    Ok(sortables.clone())
}

/// Port of `uniq_list` (`Functions.java:686`); keeps the first occurrence, like `distinct`.
pub fn uniq_list(values: Vec<String>) -> Result<Vec<String>, String> {
    let mut seen = HashSet::new();
    Ok(values
        .into_iter()
        .filter(|v| seen.insert(v.clone()))
        .collect())
}

/// Port of `not` (`Functions.java:749`).
pub fn not(b: bool) -> Result<bool, String> {
    Ok(!b)
}

/// Port of `greater_equal` (`Functions.java:759`); the original takes `float`.
pub fn greater_equal(a: f64, b: f64) -> Result<bool, String> {
    Ok((a as f32) >= (b as f32))
}

/// Port of `less_equal` (`Functions.java:769`); the original takes `float`.
pub fn less_equal(a: f64, b: f64) -> Result<bool, String> {
    Ok((a as f32) <= (b as f32))
}

/// Port of `greater` (`Functions.java:779`); the original takes `float`.
pub fn greater(a: f64, b: f64) -> Result<bool, String> {
    Ok((a as f32) > (b as f32))
}

/// Port of `less` (`Functions.java:789`); the original takes `float`.
pub fn less(a: f64, b: f64) -> Result<bool, String> {
    Ok((a as f32) < (b as f32))
}

/// Port of `degree_to_radians` (`Functions.java:799`).
pub fn degree_to_radians(degree: f64) -> Result<f64, String> {
    Ok(degree * (std::f64::consts::PI / 180.0))
}

/// Port of `cardinal_to_radians` (`Functions.java:812`).
pub fn cardinal_to_radians(cardinal: String) -> Result<Option<f64>, String> {
    let to_radians = |deg: f64| deg * (std::f64::consts::PI / 180.0);
    Ok(match cardinal.to_lowercase().as_str() {
        "n" | "north" => Some(0.0),
        "ne" | "northeast" => Some(to_radians(45.0)),
        "e" | "east" => Some(to_radians(90.0)),
        "se" | "southeast" => Some(to_radians(135.0)),
        "s" | "south" => Some(std::f64::consts::PI),
        "sw" | "southwest" => Some(to_radians(225.0)),
        "w" | "west" => Some(to_radians(270.0)),
        "nw" | "northwest" => Some(to_radians(315.0)),
        _ => None,
    })
}

/// Port of `replace` (`Functions.java:1053`).
pub fn replace(s: String, target: String, replacement: String) -> Result<String, String> {
    Ok(s.replace(&target, &replacement))
}

/// Port of `upper` (`Functions.java:1064`).
pub fn upper(s: String) -> Result<String, String> {
    Ok(s.to_uppercase())
}

/// Port of `lower` (`Functions.java:1075`).
pub fn lower(s: String) -> Result<String, String> {
    Ok(java_lower(&s))
}

/// Port of `title` (`Functions.java:1088`).
pub fn title(str: String) -> Result<String, String> {
    // Java walks UTF-16 code units and maps each with Character.toTitleCase/toLowerCase,
    // so surrogate halves and already-titlecase digraphs stay as they are.
    let mut out: Vec<u16> = Vec::with_capacity(str.len());
    let mut capitalize_next = true;
    for unit in str.encode_utf16() {
        let c = char::from_u32(u32::from(unit));
        let is_ws = c.is_some_and(java_is_whitespace);
        if is_ws {
            capitalize_next = true;
            out.push(unit);
        } else if capitalize_next {
            out.push(c.map_or(unit, |c| {
                u16::try_from(u32::from(simple_title(c))).unwrap_or(unit)
            }));
            capitalize_next = false;
        } else {
            out.push(c.map_or(unit, |c| {
                u16::try_from(u32::from(simple_lower(c))).unwrap_or(unit)
            }));
        }
    }
    String::from_utf16(&out).map_err(|e| format!("IllegalArgumentException: {e}"))
}

/// Port of `trim` (`Functions.java:1116`).
pub fn trim(s: String) -> Result<String, String> {
    Ok(s.trim_matches(is_stripped_char).to_string())
}

/// Port of `trim_list` (`Functions.java:1128`).
pub fn trim_list(strings: Vec<String>) -> Result<Vec<String>, String> {
    Ok(strings
        .into_iter()
        .map(|s| s.trim_matches(is_stripped_char).to_string())
        .filter(|s| !s.is_empty())
        .collect())
}

/// Port of `is_similar` (`Functions.java:1140`).
pub fn is_similar(string1: String, string2: String) -> Result<bool, String> {
    let distance = levenshtein_utf16(&string1, &string2);
    if distance > 2 && string1.encode_utf16().count() == string2.encode_utf16().count() {
        Ok(java_equals_ignore_case(
            &de_accent(&string1),
            &de_accent(&string2),
        ))
    } else {
        Ok(distance > 0 && distance <= 2)
    }
}

/// Port of `URL_decode` (`Functions.java:1153`), `URLDecoder.decode(s, UTF_8)`.
pub fn url_decode(s: String) -> Result<String, String> {
    let mut out = String::with_capacity(s.len());
    let mut bytes: Vec<u8> = Vec::new();
    let flush = |bytes: &mut Vec<u8>, out: &mut String| {
        if !bytes.is_empty() {
            out.push_str(&String::from_utf8_lossy(bytes));
            bytes.clear();
        }
    };
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '%' => {
                let hi = chars.next();
                let lo = chars.next();
                let hex = |c: Option<char>| c.and_then(|c| c.to_digit(16));
                match (hex(hi), hex(lo)) {
                    (Some(h), Some(l)) => bytes.push((h * 16 + l) as u8),
                    _ => {
                        return Err("IllegalArgumentException: URLDecoder: Incomplete trailing escape (%) pattern".to_string())
                    }
                }
            }
            '+' => {
                flush(&mut bytes, &mut out);
                out.push(' ');
            }
            other => {
                flush(&mut bytes, &mut out);
                out.push(other);
            }
        }
    }
    flush(&mut bytes, &mut out);
    Ok(out)
}

/// Port of `URL_encode` (`Functions.java:1172`), `URLEncoder.encode(s, UTF_8)`.
pub fn url_encode(s: String) -> Result<String, String> {
    let mut out = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'.' | b'-' | b'*' | b'_' => {
                out.push(b as char)
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    Ok(out)
}

/// Port of `XML_encode` (`Functions.java:1183`), `XmlWriter.encode`.
pub fn xml_encode(s: String) -> Result<String, String> {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            '&' => out.push_str("&amp;"),
            '\n' => out.push_str("&#xA;"),
            '\r' => out.push_str("&#xD;"),
            '\t' => out.push_str("&#x9;"),
            other => out.push(other),
        }
    }
    Ok(out)
}

/// Port of `siunit_length` (`Functions.java:1195`).
pub fn siunit_length(s: String) -> Result<Option<String>, String> {
    match unit_to_meter(&s) {
        Ok(meters) => Ok(Some(java_double_to_string(meters))),
        Err(_) => Ok(None),
    }
}

/// Port of `CRC32_checksum` (`Functions.java:1211`).
pub fn crc32_checksum(s: String) -> Result<i64, String> {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in s.as_bytes() {
        crc ^= u32::from(b);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    Ok(i64::from(!crc))
}

/// Port of `to_boolean` (`Functions.java:1366`).
pub fn to_boolean(value: String) -> Result<bool, String> {
    Ok(value.eq_ignore_ascii_case("true"))
}

/// Port of `to_byte` (`Functions.java:1377`).
pub fn to_byte(value: String) -> Result<i64, String> {
    Ok(i64::from(java_parse_byte(&value)?))
}

/// Port of `to_short` (`Functions.java:1388`).
pub fn to_short(value: String) -> Result<i64, String> {
    Ok(i64::from(java_parse_short(&value)?))
}

/// Port of `to_int` (`Functions.java:1399`).
pub fn to_int(value: String) -> Result<i64, String> {
    Ok(i64::from(java_parse_int(&value)?))
}

/// Port of `to_long` (`Functions.java:1410`).
pub fn to_long(value: String) -> Result<i64, String> {
    java_parse_long(&value)
}

/// Port of `to_float` (`Functions.java:1421`).
pub fn to_float(value: String) -> Result<f64, String> {
    Ok(f64::from(java_parse_double(&value)? as f32))
}

/// Port of `to_double` (`Functions.java:1432`).
pub fn to_double(value: String) -> Result<f64, String> {
    java_parse_double(&value)
}
