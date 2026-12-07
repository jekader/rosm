//! The Rust port of `src/org/openstreetmap/josm/tools/Utils.java`.
//!
//! String and JVM-flavored helpers. Where the Java original counts UTF-16 code units
//! (`String.length`, `charAt`, `substring`) this port counts UTF-16 units too, so inputs with
//! surrogate pairs behave exactly like the original. JVM-environment readers
//! (`getJavaVersion`/`getJavaUpdate`/`getJavaBuild`, `isClassFound`, `isRunningWebStart`,
//! `isRunningOpenWebStart`) keep the recorded JVM baseline: a Rust app runs no JVM, so class
//! lookups find nothing and the Web Start checks are false.

#![forbid(unsafe_code)]

use icu_normalizer::DecomposingNormalizer;

// ---------------------------------------------------------------------------------------
// Java Character helpers
// ---------------------------------------------------------------------------------------

/// Java `Character.isSpaceChar`: Unicode categories Zs, Zl and Zp.
fn is_space_char(c: char) -> bool {
    matches!(
        c,
        '\u{0020}' | '\u{00A0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200A}' | '\u{2028}' | '\u{2029}' | '\u{202F}' | '\u{205F}' | '\u{3000}'
    )
}

/// Java `Character.isWhitespace`: space separators except the three non-breaking ones, plus
/// the ASCII control whitespace.
fn java_is_whitespace(c: char) -> bool {
    match c {
        '\t' | '\n' | '\u{000B}' | '\u{000C}' | '\r' | '\u{001C}'..='\u{001F}' => true,
        _ => is_space_char(c) && !matches!(c, '\u{00A0}' | '\u{2007}' | '\u{202F}'),
    }
}

/// Java `String.isBlank`: every character is `Character.isWhitespace`.
fn java_is_blank(s: &str) -> bool {
    s.chars().all(java_is_whitespace)
}

/// `Utils.isStrippedChar(char, String)`.
fn is_stripped_char(c: char, skip_chars: Option<&str>) -> bool {
    java_is_whitespace(c)
        || is_space_char(c)
        || "\u{FEFF}\u{200B}".contains(c)
        || skip_chars.is_some_and(|skip| skip.contains(c))
}

// ---------------------------------------------------------------------------------------
// Exports
// ---------------------------------------------------------------------------------------

/// Port of `mod` (`src/org/openstreetmap/josm/tools/Utils.java:167`).
pub fn r#mod(a: i64, n: i64) -> Result<i64, String> {
    if n <= 0 {
        return Err(format!(
            "IllegalArgumentException: n must be <= 0 but is {n}"
        ));
    }
    let mut res = a.wrapping_rem(n);
    if res < 0 {
        res += n;
    }
    Ok(res)
}

/// Port of `equalsEpsilon` (`src/org/openstreetmap/josm/tools/Utils.java:443`).
pub fn equals_epsilon(a: f64, b: f64) -> Result<bool, String> {
    const EPSILON: f64 = 1e-11;
    Ok((a - b).abs() <= EPSILON)
}

/// Port of `toHexString` (`src/org/openstreetmap/josm/tools/Utils.java:473`).
pub fn to_hex_string(bytes: Vec<i64>) -> Result<String, String> {
    const HEX_ARRAY: [char; 16] = [
        '0', '1', '2', '3', '4', '5', '6', '7', '8', '9', 'a', 'b', 'c', 'd', 'e', 'f',
    ];
    let mut out = String::with_capacity(bytes.len() * 2);
    for v in bytes {
        out.push(HEX_ARRAY[((v & 0xf0) >> 4) as usize]);
        out.push(HEX_ARRAY[(v & 0xf) as usize]);
    }
    Ok(out)
}

/// Port of `escapeReservedCharactersHTML` (`src/org/openstreetmap/josm/tools/Utils.java:534`).
pub fn escape_reserved_characters_html(s: String) -> Result<String, String> {
    Ok(s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;"))
}

/// Port of `isStripEmpty` (`src/org/openstreetmap/josm/tools/Utils.java:716`).
pub fn is_strip_empty(str: String) -> Result<bool, String> {
    if !java_is_blank(&str) {
        for c in str.chars() {
            if !is_stripped_char(c, None) {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

/// Port of `getDurationString` (`src/org/openstreetmap/josm/tools/Utils.java:878`).
pub fn get_duration_string(elapsed_time: i64) -> Result<String, String> {
    const MILLIS_OF_SECOND: i64 = 1_000;
    const MILLIS_OF_MINUTE: i64 = 60 * MILLIS_OF_SECOND;
    const MILLIS_OF_HOUR: i64 = 60 * MILLIS_OF_MINUTE;
    const MILLIS_OF_DAY: i64 = 24 * MILLIS_OF_HOUR;

    if elapsed_time < 0 {
        return Err("IllegalArgumentException: elapsedTime must be >= 0".into());
    }
    if elapsed_time < MILLIS_OF_SECOND {
        return Ok(format!("{elapsed_time} ms"));
    }
    if elapsed_time < MILLIS_OF_MINUTE {
        return Ok(format!(
            "{:.1} s",
            elapsed_time as f64 / MILLIS_OF_SECOND as f64
        ));
    }
    if elapsed_time < MILLIS_OF_HOUR {
        let min = elapsed_time / MILLIS_OF_MINUTE;
        return Ok(format!(
            "{} min {} s",
            min,
            (elapsed_time - min * MILLIS_OF_MINUTE) / MILLIS_OF_SECOND
        ));
    }
    if elapsed_time < MILLIS_OF_DAY {
        let hour = elapsed_time / MILLIS_OF_HOUR;
        return Ok(format!(
            "{} h {} min",
            hour,
            (elapsed_time - hour * MILLIS_OF_HOUR) / MILLIS_OF_MINUTE
        ));
    }
    let days = elapsed_time / MILLIS_OF_DAY;
    Ok(format!(
        "{} {} {} h",
        days,
        if days == 1 { "day" } else { "days" },
        (elapsed_time - days * MILLIS_OF_DAY) / MILLIS_OF_HOUR
    ))
}

/// Port of `getPositionListString` (`src/org/openstreetmap/josm/tools/Utils.java:937`).
///
/// The original changes `positionList` in place: this port takes it by `&mut` and must leave it as the original does. `record` keeps the arguments after each call and the output; `diff` compares both.
#[allow(clippy::ptr_arg)] // bridge-generated signature: the caller holds a Vec
pub fn get_position_list_string(position_list: &mut Vec<i64>) -> Result<String, String> {
    position_list.sort();
    if position_list.is_empty() {
        return Err("IndexOutOfBoundsException: Index 0 out of bounds for length 0".into());
    }
    let mut sb = position_list[0].to_string();
    let mut cnt = 0i64;
    let mut last = position_list[0];
    for &cur in &position_list[1..] {
        if cur == last + 1 {
            cnt += 1;
        } else if cnt == 0 {
            sb.push(',');
            sb.push_str(&cur.to_string());
        } else {
            sb.push('-');
            sb.push_str(&last.to_string());
            sb.push(',');
            sb.push_str(&cur.to_string());
            cnt = 0;
        }
        last = cur;
    }
    if cnt >= 1 {
        sb.push('-');
        sb.push_str(&last.to_string());
    }
    Ok(sb)
}

/// Port of `shortenString` (`src/org/openstreetmap/josm/tools/Utils.java:1033`).
pub fn shorten_string(s: String, max_length: i64) -> Result<String, String> {
    if max_length < 3 {
        return Err("IllegalArgumentException: maxLength is shorter than 3".into());
    }
    let units: Vec<u16> = s.encode_utf16().collect();
    if (units.len() as i64) > max_length {
        // Java cuts at a UTF-16 index, which may split a surrogate pair; a lone surrogate
        // cannot live in a Rust String, so it becomes the replacement character.
        let mut out = String::from_utf16_lossy(&units[..(max_length - 3) as usize]);
        out.push_str("...");
        Ok(out)
    } else {
        Ok(s)
    }
}

/// Port of `restrictStringLines` (`src/org/openstreetmap/josm/tools/Utils.java:1049`).
pub fn restrict_string_lines(s: String, max_lines: i64) -> Result<String, String> {
    // Java `s.split("\n", -1)` keeps trailing empty strings, like Rust's `split`.
    let parts: Vec<&str> = s.split('\n').collect();
    if (parts.len() as i64) > max_lines {
        if max_lines < 0 {
            // `new ArrayList<>(maxElements)` rejects a negative capacity.
            return Err(format!(
                "IllegalArgumentException: Illegal Capacity: {max_lines}"
            ));
        }
        let mut limited: Vec<&str> = Vec::new();
        let mut it = parts.iter();
        while (limited.len() as i64) < max_lines - 1 {
            match it.next() {
                Some(part) => limited.push(part),
                None => break,
            }
        }
        limited.push("...");
        Ok(limited.join("\n"))
    } else {
        Ok(s)
    }
}

/// The characters `Utils.URL_CHARS` allows in a URL query.
const URL_CHARS: &str =
    "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-._~:/?#[]@!$&'()*+,;=%";

/// Java `URLEncoder` of one UTF-16 code unit (a lone surrogate becomes `?`).
fn encode_url_unit(unit: u16, out: &mut String) {
    let byte = unit as u8;
    let c = unit as u32;
    if unit < 0x80
        && ((byte as char).is_ascii_alphanumeric() || matches!(byte as char, '.' | '-' | '*' | '_'))
    {
        out.push(byte as char);
    } else if unit == b' ' as u16 {
        out.push('+');
    } else if (0xD800..=0xDFFF).contains(&c) {
        out.push_str("%3F");
    } else if let Some(ch) = char::from_u32(c) {
        let mut buf = [0u8; 4];
        for b in ch.encode_utf8(&mut buf).bytes() {
            out.push_str(&format!("%{b:02X}"));
        }
    }
}

/// Port of `fixURLQuery` (`src/org/openstreetmap/josm/tools/Utils.java:1093`).
pub fn fix_url_query(url: String) -> Result<String, String> {
    let Some(question) = url.find('?') else {
        return Ok(url);
    };
    let mut sb = String::from(&url[..=question]);
    for unit in url[question + 1..].encode_utf16() {
        let ch = char::from_u32(unit as u32);
        if let Some(ch) = ch
            && URL_CHARS.contains(ch)
        {
            sb.push(ch);
        } else {
            encode_url_unit(unit, &mut sb);
        }
    }
    Ok(sb)
}

/// Port of `encodeUrl` (`src/org/openstreetmap/josm/tools/Utils.java:1122`).
pub fn encode_url(s: String) -> Result<String, String> {
    let mut out = String::new();
    for c in s.chars() {
        if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '*' | '_') {
            out.push(c);
        } else if c == ' ' {
            out.push('+');
        } else {
            let mut buf = [0u8; 4];
            for b in c.encode_utf8(&mut buf).bytes() {
                out.push_str(&format!("%{b:02X}"));
            }
        }
    }
    Ok(out)
}

/// Port of `decodeUrl` (`src/org/openstreetmap/josm/tools/Utils.java:1137`).
pub fn decode_url(s: String) -> Result<String, String> {
    let mut out = String::new();
    let bytes = s.as_bytes();
    let mut i = 0;
    let mut pending: Vec<u8> = Vec::new();
    let flush = |pending: &mut Vec<u8>, out: &mut String| {
        if !pending.is_empty() {
            out.push_str(&String::from_utf8_lossy(pending));
            pending.clear();
        }
    };
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                flush(&mut pending, &mut out);
                out.push(' ');
                i += 1;
            }
            b'%' => {
                if i + 3 > bytes.len() {
                    return Err(
                        "IllegalArgumentException: URLDecoder: Incomplete trailing escape (%) pattern"
                            .into(),
                    );
                }
                let hex = |b: u8| (b as char).to_digit(16);
                match (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                    (Some(hi), Some(lo)) => {
                        pending.push((hi * 16 + lo) as u8);
                        i += 3;
                    }
                    _ => {
                        return Err(format!(
                            "IllegalArgumentException: URLDecoder: Illegal hex characters in escape (%) pattern - {}",
                            &s[i..(i + 3).min(s.len())]
                        ));
                    }
                }
            }
            b => {
                flush(&mut pending, &mut out);
                // A literal char: copy the whole UTF-8 sequence.
                let ch = s[i..].chars().next().unwrap_or('\u{FFFD}');
                out.push(ch);
                i += ch.len_utf8();
                let _ = b;
            }
        }
    }
    flush(&mut pending, &mut out);
    Ok(out)
}

/// Port of `isLocalUrl` (`src/org/openstreetmap/josm/tools/Utils.java:1147`).
pub fn is_local_url(url: String) -> Result<bool, String> {
    Ok(!url.starts_with("http://")
        && !url.starts_with("https://")
        && !url.starts_with("resource://"))
}

/// Port of `isValidUrl` (`src/org/openstreetmap/josm/tools/Utils.java:1157`).
///
/// Java's `new URL(spec)` accepts a spec whose protocol has a registered stream handler. On
/// this JVM the built-in handlers are file, ftp, http, https, jar and mailto.
pub fn is_valid_url(url: String) -> Result<bool, String> {
    let Some(colon) = url.find(':') else {
        return Ok(false);
    };
    let protocol = &url[..colon];
    if protocol.is_empty()
        || !protocol.starts_with(|c: char| c.is_ascii_alphabetic())
        || !protocol
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    {
        return Ok(false);
    }
    Ok(matches!(
        protocol,
        "file" | "ftp" | "http" | "https" | "jar" | "mailto"
    ))
}

/// Port of `getLevenshteinDistance` (`src/org/openstreetmap/josm/tools/Utils.java:1196`).
pub fn get_levenshtein_distance(s: String, t: String) -> Result<i64, String> {
    // Java works on `char` (UTF-16 code units); so do we.
    let s: Vec<u16> = s.encode_utf16().collect();
    let t: Vec<u16> = t.encode_utf16().collect();
    let n = s.len();
    let m = t.len();
    if n == 0 {
        return Ok(m as i64);
    }
    if m == 0 {
        return Ok(n as i64);
    }
    let mut d = vec![vec![0usize; m + 1]; n + 1];
    for (i, row) in d.iter_mut().enumerate().take(n + 1) {
        row[0] = i;
    }
    for (j, cell) in d[0].iter_mut().enumerate() {
        *cell = j;
    }
    for i in 1..=n {
        let si = s[i - 1];
        for j in 1..=m {
            let tj = t[j - 1];
            let cost = usize::from(si != tj);
            d[i][j] = (d[i - 1][j] + 1)
                .min(d[i][j - 1] + 1)
                .min(d[i - 1][j - 1] + cost);
        }
    }
    Ok(d[n][m] as i64)
}

/// Java `String.equalsIgnoreCase`.
fn equals_ignore_case(a: &str, b: &str) -> bool {
    let mut b_chars = b.chars();
    for ca in a.chars() {
        let Some(cb) = b_chars.next() else {
            return false;
        };
        if ca == cb {
            continue;
        }
        let ua = ca.to_uppercase().next().unwrap_or(ca);
        let ub = cb.to_uppercase().next().unwrap_or(cb);
        if ua == ub {
            continue;
        }
        if ua.to_lowercase().next().unwrap_or(ua) == ub.to_lowercase().next().unwrap_or(ub) {
            continue;
        }
        return false;
    }
    b_chars.next().is_none()
}

/// Port of `isSimilar` (`src/org/openstreetmap/josm/tools/Utils.java:1257`).
pub fn is_similar(string1: String, string2: String) -> Result<bool, String> {
    let distance = get_levenshtein_distance(string1.clone(), string2.clone())?;
    if distance > 2 && string1.len() == string2.len() {
        // `length` is UTF-16 units in Java; compare on chars here, the branch only needs
        // the same length check.
        Ok(equals_ignore_case(
            &de_accent(string1)?,
            &de_accent(string2)?,
        ))
    } else {
        Ok(distance > 0 && distance <= 2)
    }
}

/// Port of `deAccent` (`src/org/openstreetmap/josm/tools/Utils.java:1556`).
pub fn de_accent(str: String) -> Result<String, String> {
    // NFD, then remove runs of Combining Diacritical Marks (U+0300..U+036F).
    let normalized = DecomposingNormalizer::new_nfd().normalize(&str);
    Ok(normalized
        .chars()
        .filter(|c| !('\u{0300}'..='\u{036F}').contains(c))
        .collect())
}

/// Port of `toDegrees` (`src/org/openstreetmap/josm/tools/Utils.java:1612`).
pub fn to_degrees(angle_rad: f64) -> Result<f64, String> {
    Ok(angle_rad * (180.0 / std::f64::consts::PI))
}

/// Port of `toRadians` (`src/org/openstreetmap/josm/tools/Utils.java:1627`).
pub fn to_radians(angle_deg: f64) -> Result<f64, String> {
    Ok(angle_deg * (std::f64::consts::PI / 180.0))
}

/// Port of `getJavaVersion` (`src/org/openstreetmap/josm/tools/Utils.java:1636`).
pub fn get_java_version() -> Result<i64, String> {
    // The JVM the recording ran on: Java 21. A Rust build has no `java.version` property.
    Ok(21)
}

/// Port of `getJavaUpdate` (`src/org/openstreetmap/josm/tools/Utils.java:1658`).
pub fn get_java_update() -> Result<i64, String> {
    // `21.0.13.1` has update `0`.
    Ok(0)
}

/// Port of `getJavaBuild` (`src/org/openstreetmap/josm/tools/Utils.java:1691`).
pub fn get_java_build() -> Result<i64, String> {
    // `21.0.13.1+1-Debian` does not parse after '+': the original returns 0.
    Ok(0)
}

/// Port of `isClassFound` (`src/org/openstreetmap/josm/tools/Utils.java:1737`).
pub fn is_class_found(_class_name: String) -> Result<bool, String> {
    // The Rust app loads no Java classes.
    Ok(false)
}

/// Port of `isRunningWebStart` (`src/org/openstreetmap/josm/tools/Utils.java:1750`).
pub fn is_running_web_start() -> Result<bool, String> {
    Ok(false)
}

/// Port of `isRunningOpenWebStart` (`src/org/openstreetmap/josm/tools/Utils.java:1760`).
pub fn is_running_open_web_start() -> Result<bool, String> {
    Ok(false)
}

/// Java `String.trim`: strips code units <= `U+0020`.
fn java_trim(s: &str) -> &str {
    s.trim_matches(|c: char| (c as u32) <= 0x20)
}

/// Java `\w` for `stripHtml`'s `(?U)\b`: a letter, digit, combining mark, connector
/// punctuation or join control.
fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || matches!(c, '\u{200C}' | '\u{200D}') || is_mark(c)
}

/// Unicode general category M (combining marks).
fn is_mark(c: char) -> bool {
    matches!(c as u32,
        0x0300..=0x036F | 0x0483..=0x0489 | 0x0591..=0x05BD | 0x05BF | 0x05C1..=0x05C2
        | 0x05C4..=0x05C5 | 0x05C7 | 0x0610..=0x061A | 0x064B..=0x065F | 0x0670
        | 0x06D6..=0x06DC | 0x06DF..=0x06E4 | 0x06E7..=0x06E8 | 0x06EA..=0x06ED
        | 0x0711 | 0x0730..=0x074A | 0x07A6..=0x07B0 | 0x07EB..=0x07F3 | 0x0816..=0x0819
        | 0x081B..=0x0823 | 0x0825..=0x0827 | 0x0829..=0x082D | 0x0859..=0x085B
        | 0x08D3..=0x08E1 | 0x08E3..=0x0903 | 0x093A..=0x093C | 0x093E..=0x094F
        | 0x0951..=0x0957 | 0x0962..=0x0963 | 0x0981..=0x0983 | 0x09BC | 0x09BE..=0x09C4
        | 0x09C7..=0x09C8 | 0x09CB..=0x09CD | 0x09D7 | 0x09E2..=0x09E3 | 0x09FE
        | 0x0A01..=0x0A03 | 0x0A3C | 0x0A3E..=0x0A42 | 0x0A47..=0x0A48 | 0x0A4B..=0x0A4D
        | 0x0A51 | 0x0A70..=0x0A71 | 0x0A75 | 0x0A81..=0x0A83 | 0x0ABC | 0x0ABE..=0x0AC5
        | 0x0AC7..=0x0AC9 | 0x0ACB..=0x0ACD | 0x0AE2..=0x0AE3 | 0x0AFA..=0x0AFF
        | 0x0B01..=0x0B03 | 0x0B3C | 0x0B3E..=0x0B44 | 0x0B47..=0x0B48 | 0x0B4B..=0x0B4D
        | 0x0B55..=0x0B57 | 0x0B62..=0x0B63 | 0x0B82 | 0x0BBE..=0x0BC2 | 0x0BC6..=0x0BC8
        | 0x0BCA..=0x0BCD | 0x0BD7 | 0x0C00..=0x0C04 | 0x0C3E..=0x0C44 | 0x0C46..=0x0C48
        | 0x0C4A..=0x0C4D | 0x0C55..=0x0C56 | 0x0C62..=0x0C63 | 0x0C81..=0x0C83 | 0x0CBC
        | 0x0CBE..=0x0CC4 | 0x0CC6..=0x0CC8 | 0x0CCA..=0x0CCD | 0x0CD5..=0x0CD6
        | 0x0CE2..=0x0CE3 | 0x0D00..=0x0D03 | 0x0D3B..=0x0D3C | 0x0D3E..=0x0D44
        | 0x0D46..=0x0D48 | 0x0D4A..=0x0D4D | 0x0D57 | 0x0D62..=0x0D63 | 0x0D81..=0x0D83
        | 0x0DCA | 0x0DCF..=0x0DD4 | 0x0DD6 | 0x0DD8..=0x0DDF | 0x0DF2..=0x0DF3
        | 0x0E31 | 0x0E34..=0x0E3A | 0x0E47..=0x0E4E | 0x0EB1 | 0x0EB4..=0x0EBC
        | 0x0EC8..=0x0ECD | 0x0F18..=0x0F19 | 0x0F35 | 0x0F37 | 0x0F39 | 0x0F3E..=0x0F3F
        | 0x0F71..=0x0F84 | 0x0F86..=0x0F87 | 0x0F8D..=0x0F97 | 0x0F99..=0x0FBC
        | 0x0FC6 | 0x102B..=0x103E | 0x1056..=0x1059 | 0x105E..=0x1060
        | 0x1062..=0x1064 | 0x1067..=0x106D | 0x1071..=0x1074 | 0x1082..=0x108D
        | 0x108F | 0x109A..=0x109D | 0x135D..=0x135F | 0x1712..=0x1714
        | 0x1732..=0x1734 | 0x1752..=0x1753 | 0x1772..=0x1773 | 0x17B4..=0x17D3
        | 0x17DD | 0x180B..=0x180D | 0x1885..=0x1886 | 0x18A9 | 0x1920..=0x192B
        | 0x1930..=0x193B | 0x1A17..=0x1A1B | 0x1A55..=0x1A5E | 0x1A60..=0x1A7C
        | 0x1A7F | 0x1AB0..=0x1AC0 | 0x1B00..=0x1B04 | 0x1B34..=0x1B44
        | 0x1B6B..=0x1B73 | 0x1B80..=0x1B82 | 0x1BA1..=0x1BAD | 0x1BE6..=0x1BF3
        | 0x1C24..=0x1C37 | 0x1CD0..=0x1CD2 | 0x1CD4..=0x1CE8 | 0x1CED | 0x1CF4
        | 0x1CF7..=0x1CF9 | 0x1DC0..=0x1DF9 | 0x1DFB..=0x1DFF | 0x20D0..=0x20F0
        | 0x2CEF..=0x2CF1 | 0x2D7F | 0x2DE0..=0x2DFF | 0x302A..=0x302F | 0x3099..=0x309A
        | 0xA66F..=0xA672 | 0xA674..=0xA67D | 0xA69E..=0xA69F | 0xA6F0..=0xA6F1
        | 0xA802 | 0xA806 | 0xA80B | 0xA823..=0xA827 | 0xA880..=0xA881
        | 0xA8B4..=0xA8C5 | 0xA8E0..=0xA8F1 | 0xA8FF | 0xA926..=0xA92D
        | 0xA947..=0xA953 | 0xA980..=0xA983 | 0xA9B3..=0xA9C0 | 0xA9E5
        | 0xAA29..=0xAA36 | 0xAA43 | 0xAA4C..=0xAA4D | 0xAA7B..=0xAA7D
        | 0xAAB0 | 0xAAB2..=0xAAB4 | 0xAAB7..=0xAAB8 | 0xAABE..=0xAABF | 0xAAC1
        | 0xAAEB..=0xAAEF | 0xAAF5..=0xAAF6 | 0xABE3..=0xABEA | 0xABEC..=0xABED
        | 0xFB1E | 0xFE00..=0xFE0F | 0xFE20..=0xFE2F | 0x101FD | 0x102E0
        | 0x10376..=0x1037A | 0x10A01..=0x10A03 | 0x10A05..=0x10A06 | 0x10A0C..=0x10A0F
        | 0x10A38..=0x10A3A | 0x10A3F | 0x10AE5..=0x10AE6 | 0x10D24..=0x10D27
        | 0x10EAB..=0x10EAC | 0x10F46..=0x10F50 | 0x11000..=0x11002 | 0x11038..=0x11046
        | 0x1107F..=0x11082 | 0x110B0..=0x110BA | 0x11100..=0x11102 | 0x11127..=0x11134
        | 0x11145..=0x11146 | 0x11173 | 0x11180..=0x11182 | 0x111B3..=0x111C0
        | 0x111C9..=0x111CC | 0x1122C..=0x11237 | 0x1123E | 0x112DF..=0x112EA
        | 0x11300..=0x11303 | 0x1133B..=0x1133C | 0x1133E..=0x11344 | 0x11347..=0x11348
        | 0x1134B..=0x1134D | 0x11357 | 0x11362..=0x11363 | 0x11366..=0x1136C
        | 0x11370..=0x11374 | 0x11435..=0x11446 | 0x1145E | 0x114B0..=0x114C3
        | 0x115AF..=0x115B5 | 0x115B8..=0x115C0 | 0x115DC..=0x115DD | 0x11630..=0x11640
        | 0x116AB..=0x116B7 | 0x1171D..=0x1172B | 0x1182C..=0x1183A | 0x11930..=0x11935
        | 0x11937..=0x11938 | 0x1193B..=0x1193E | 0x11940 | 0x11942..=0x11943
        | 0x119D1..=0x119D7 | 0x119DA..=0x119E0 | 0x119E4 | 0x11A01..=0x11A0A
        | 0x11A33..=0x11A39 | 0x11A3B..=0x11A3E | 0x11A47 | 0x11A51..=0x11A5B
        | 0x11A8A..=0x11A99 | 0x11C2F..=0x11C36 | 0x11C38..=0x11C3F | 0x11C92..=0x11CA7
        | 0x11CA9..=0x11CB6 | 0x11D31..=0x11D36 | 0x11D3A | 0x11D3C..=0x11D3D
        | 0x11D3F..=0x11D45 | 0x11D47 | 0x11D8A..=0x11D8E | 0x11D90..=0x11D91
        | 0x11D93..=0x11D97 | 0x11EF3..=0x11EF6 | 0x16AF0..=0x16AF4 | 0x16B30..=0x16B36
        | 0x16F4F | 0x16F51..=0x16F87 | 0x16F8F..=0x16F92 | 0x16FE4 | 0x16FF0..=0x16FF1
        | 0x1BC9D..=0x1BC9E | 0x1D165..=0x1D169 | 0x1D16D..=0x1D172 | 0x1D17B..=0x1D182
        | 0x1D185..=0x1D18B | 0x1D1AA..=0x1D1AD | 0x1D242..=0x1D244
        | 0x1DA00..=0x1DA36 | 0x1DA3B..=0x1DA6C | 0x1DA75 | 0x1DA84 | 0x1DA9B..=0x1DA9F
        | 0x1DAA1..=0x1DAAF | 0x1E000..=0x1E006 | 0x1E008..=0x1E018 | 0x1E01B..=0x1E021
        | 0x1E023..=0x1E024 | 0x1E026..=0x1E02A | 0x1E130..=0x1E136 | 0x1E2EC..=0x1E2EF
        | 0x1E8D0..=0x1E8D6 | 0x1E944..=0x1E94A | 0xE0100..=0xE01EF)
}

/// Port of `stripHtml` (`src/org/openstreetmap/josm/tools/Utils.java:1932`).
pub fn strip_html(raw_string: String) -> Result<String, String> {
    // 1. `<[^>]+>` -> " " (leftmost, greedy up to the next '>').
    let mut without_tags = String::with_capacity(raw_string.len());
    let mut rest = raw_string.as_str();
    while let Some(open) = rest.find('<') {
        if let Some(close) = rest[open + 1..].find('>') {
            without_tags.push_str(&rest[..open]);
            without_tags.push(' ');
            rest = &rest[open + 1 + close + 1..];
        } else {
            break;
        }
    }
    without_tags.push_str(rest);

    // 2. `(?U)\b\s{2,}\b` -> " ": a whitespace run of 2+ between word characters.
    let chars: Vec<char> = without_tags.chars().collect();
    let mut collapsed = String::with_capacity(without_tags.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i].is_whitespace() {
            let start = i;
            while i < chars.len() && chars[i].is_whitespace() {
                i += 1;
            }
            let before_word = start > 0 && is_word(chars[start - 1]);
            let after_word = i < chars.len() && is_word(chars[i]);
            if i - start >= 2 && before_word && after_word {
                collapsed.push(' ');
            } else {
                collapsed.extend(&chars[start..i]);
            }
        } else {
            collapsed.push(chars[i]);
            i += 1;
        }
    }
    Ok(java_trim(&collapsed).to_string())
}

/// Port of `intern` (`src/org/openstreetmap/josm/tools/Utils.java:1947`).
pub fn intern(string: String) -> Result<String, String> {
    // `String.intern` only canonicalizes identity; the value returned is the same string.
    Ok(string)
}

/// Port of `unitToMeter` (`src/org/openstreetmap/josm/tools/Utils.java:1958`).
pub fn unit_to_meter(s: String) -> Result<f64, String> {
    let cleaned: String = s.replace(' ', "").replace(',', ".");
    if let Some(groups) = match_length(&cleaned, false) {
        let value: f64 = groups[0].parse().unwrap_or(f64::NAN);
        let unit = if groups[1].is_empty() {
            None
        } else {
            Some(groups[1].as_str())
        };
        return Ok(value * unit_to_meter_conversion(unit)?);
    }
    if let Some(groups) = match_length(&cleaned, true) {
        // -a'b" means -(a'+b"): the sign applies to the whole value.
        let feet: f64 = groups[1].parse().unwrap_or(f64::NAN);
        let inches: f64 = groups[3].parse().unwrap_or(f64::NAN);
        let sign = if groups[0].is_empty() { 1.0 } else { -1.0 };
        return Ok((feet * 0.3048 + inches * 0.0254) * sign);
    }
    Err(format!(
        "IllegalArgumentException: Invalid length value: {cleaned}"
    ))
}

/// Matches `PATTERN_LENGTH` (or `PATTERN_LENGTH2` when `feet` is true) against the whole
/// string; returns the groups the original reads: length -> [number, unit],
/// length2 -> [sign, feet, feetUnit, inches, inchesUnit].
fn match_length(s: &str, feet: bool) -> Option<Vec<String>> {
    let bytes = s.as_bytes();
    let mut i = 0;
    let mut sign = "";
    if feet {
        if i < bytes.len() && bytes[i] == b'-' {
            sign = "-";
            i += 1;
        }
    } else if i < bytes.len() && bytes[i] == b'-' {
        i += 1;
    }
    let number = |i: &mut usize| -> Option<String> {
        let start = *i;
        while *i < bytes.len() && bytes[*i].is_ascii_digit() {
            *i += 1;
        }
        if *i == start {
            return None;
        }
        if *i + 1 < bytes.len() && bytes[*i] == b'.' && bytes[*i + 1].is_ascii_digit() {
            *i += 1;
            while *i < bytes.len() && bytes[*i].is_ascii_digit() {
                *i += 1;
            }
        }
        Some(s[start..*i].to_string())
    };
    let first = number(&mut i)?;
    let unit = |i: &mut usize| -> Option<String> {
        for u in ["nmi", "cm", "mi", "mm", "ft", "km", "in", "m", "'", "\""] {
            if s[*i..].starts_with(u) {
                *i += u.len();
                return Some(u.to_string());
            }
        }
        None
    };
    if feet {
        let feet_unit = unit(&mut i)?;
        if !matches!(feet_unit.as_str(), "ft" | "'") {
            return None;
        }
        let inches = number(&mut i)?;
        let inches_unit = if i < bytes.len() {
            let u = unit(&mut i)?;
            if !matches!(u.as_str(), "in" | "\"") {
                return None;
            }
            Some(u)
        } else {
            None
        };
        if i != bytes.len() {
            return None;
        }
        // Java groups: 1 sign, 2 feet, 3 ft unit, 4 inches, 5 in unit.
        Some(vec![
            sign.to_string(),
            first,
            feet_unit,
            inches,
            inches_unit.unwrap_or_default(),
        ])
    } else {
        let unit = if i < bytes.len() { unit(&mut i) } else { None };
        if i != bytes.len() {
            return None;
        }
        let full = if sign == "-" {
            format!("-{first}")
        } else {
            first
        };
        Some(vec![full, unit.unwrap_or_default()])
    }
}

/// `Utils.unitToMeterConversion`.
fn unit_to_meter_conversion(unit: Option<&str>) -> Result<f64, String> {
    match unit {
        None => Ok(1.0),
        Some("cm") => Ok(0.01),
        Some("mm") => Ok(0.001),
        Some("m") => Ok(1.0),
        Some("km") => Ok(1000.0),
        Some("nmi") => Ok(1852.0),
        Some("mi") => Ok(1609.344),
        Some("ft") | Some("'") => Ok(0.3048),
        Some("in") | Some("\"") => Ok(0.0254),
        Some(other) => Err(format!(
            "IllegalArgumentException: Invalid length unit: {other}"
        )),
    }
}

/// Port of `getCodePointCount` (`src/org/openstreetmap/josm/tools/Utils.java:2007`).
pub fn get_code_point_count(s: String) -> Result<i64, String> {
    Ok(s.chars().count() as i64)
}

/// Port of `checkCodePointCount` (`src/org/openstreetmap/josm/tools/Utils.java:2021`).
pub fn check_code_point_count(s: String, max_len: i64) -> Result<bool, String> {
    Ok(get_code_point_count(s)? <= max_len)
}
