//! The Rust port of `src/org/openstreetmap/josm/data/validation/util/`.
//!
//! One export: `Entities.unescape`, which decodes named and numeric HTML entities
//! (`&amp;`, `&#65;`, `&#x42;`); unknown or malformed entities are left unchanged. The
//! algorithm works on UTF-16 code units like Java's `String`, and an entity value is
//! truncated to `char` exactly like Java's `(char) int` cast.

#![forbid(unsafe_code)]

mod entities_table {
    include!("entities_table.rs");
}

/// Port of `unescape` (`src/org/openstreetmap/josm/data/validation/util/Entities.java:348`).
pub fn unescape(str: String) -> Result<String, String> {
    const AMP: u16 = b'&' as u16;
    const SEMI: u16 = b';' as u16;
    const HASH: u16 = b'#' as u16;

    let s: Vec<u16> = str.encode_utf16().collect();
    let Some(first_amp) = s.iter().position(|&c| c == AMP) else {
        return Ok(str);
    };
    let mut res: Vec<u16> = s[..first_amp].to_vec();
    let len = s.len();
    let mut i = first_amp;
    while i < len {
        let c = s[i];
        if c == AMP {
            let next_idx = i + 1;
            let semi_colon_idx = match s[next_idx..].iter().position(|&x| x == SEMI) {
                Some(p) => next_idx + p,
                None => {
                    res.push(c);
                    i += 1;
                    continue;
                }
            };
            // Then the text looks like "&...&...;": keep the first ampersand.
            if let Some(p) = s[i + 1..].iter().position(|&x| x == AMP)
                && i + 1 + p < semi_colon_idx
            {
                res.push(c);
                i += 1;
                continue;
            }
            let entity_content = &s[next_idx..semi_colon_idx];
            let mut entity_value: i32 = -1;
            if !entity_content.is_empty() {
                if entity_content[0] == HASH {
                    // Escaped value content is an integer (decimal or hexadecimal).
                    if entity_content.len() > 1 {
                        let is_hex =
                            matches!(entity_content[1], c if c == b'X' as u16 || c == b'x' as u16);
                        let digits = if is_hex {
                            &entity_content[2..]
                        } else {
                            &entity_content[1..]
                        };
                        if let Ok(text) = String::from_utf16(digits) {
                            entity_value = if is_hex {
                                i32::from_str_radix(&text, 16)
                            } else {
                                text.parse::<i32>()
                            }
                            .unwrap_or(-1);
                        }
                        if entity_value > 0xFFFF {
                            entity_value = -1;
                        }
                    }
                } else {
                    // Escaped value content is an entity name.
                    let name = String::from_utf16_lossy(entity_content);
                    if let Some((_, value)) =
                        entities_table::ENTITIES.iter().find(|(n, _)| *n == name)
                    {
                        entity_value = *value as i32;
                    }
                }
            }
            if entity_value == -1 {
                res.push(AMP);
                res.extend_from_slice(entity_content);
                res.push(SEMI);
            } else {
                // Java appends `(char) entityValue`, keeping the low 16 bits.
                res.push(entity_value as u16);
            }
            i = semi_colon_idx;
        } else {
            res.push(c);
        }
        i += 1;
    }
    Ok(String::from_utf16_lossy(&res))
}
