//! CJK line breaking: character-level break opportunities with kinsoku rules.
//!
//! Chinese and Japanese text has no spaces between words, so a wrapper that
//! only breaks at whitespace either overflows or clips a long label. The
//! functions here decide where a line may break between two characters:
//!
//! - between two CJK characters (ideographs, kana, Hangul, fullwidth forms),
//! - between a CJK character and a Latin letter or digit (and back), so
//!   `答案 42 个` can break on both sides of the number,
//! - never inside a Latin word or number (`42` stays whole),
//! - never before closing punctuation or small kana (`、。，．：；？！）」』】`),
//! - never after opening punctuation (`（「『【`), and
//! - after a space or a hyphen.
//!
//! [`insert_breaks`] writes the opportunities as U+200B ZERO WIDTH SPACE, the
//! invisible character epaint's text layout treats as a break candidate. That
//! makes the rules apply to every label, menu and tooltip laid out by egui
//! without changing the visible text; the map uses [`break_opportunities`]
//! directly when it wraps a label.

use std::borrow::Cow;

/// The invisible break opportunity inserted between two characters.
pub const BREAK: char = '\u{200B}';

/// Closing punctuation and other characters that may not start a line
/// (the kinsoku "no line start" set), including small kana and iteration
/// marks that must stay with the preceding character.
const NO_START: &[u32] = &[
    0x3001, 0x3002, 0xFF0C, 0xFF0E, 0xFF1A, 0xFF1B, 0xFF1F, 0xFF01,
    0xFF09, 0xFF3D, 0xFF5D, 0x300D, 0x300F, 0x3011, 0x3009, 0x300B,
    0x3015, 0x3017, 0x3019, 0x301F, 0x2019, 0x201D, 0x002C, 0x002E,
    0x0021, 0x003F, 0x0025, 0x2026, 0x30FC, 0x3005, 0x303B, 0x3041,
    0x3043, 0x3045, 0x3047, 0x3049, 0x3063, 0x3083, 0x3085, 0x3087,
    0x308E, 0x3095, 0x3096, 0x30A1, 0x30A3, 0x30A5, 0x30A7, 0x30A9,
    0x30C3, 0x30E3, 0x30E5, 0x30E7, 0x30EE, 0x30F5, 0x30F6, 0x31F0,
    0x31F1, 0x31F2, 0x31F3, 0x31F4, 0x31F5, 0x31F6, 0x31F7, 0x31F8,
    0x31F9, 0x31FA, 0x31FB, 0x31FC, 0x31FD, 0x31FE, 0x31FF, 0x0029,
    0x005D, 0x007D,
];

/// Opening punctuation that may not end a line (the "no line end" set).
const NO_END: &[u32] = &[
    0xFF08, 0xFF3B, 0xFF5B, 0x300C, 0x300E, 0x3010, 0x3008, 0x300A,
    0x3014, 0x3016, 0x3018, 0x301A, 0x2018, 0x201C,
];

fn in_set(set: &[u32], c: char) -> bool {
    set.contains(&(c as u32))
}

/// Whether `c` belongs to a wide CJK script or its punctuation.
pub fn is_cjk(c: char) -> bool {
    matches!(c as u32,
        0x2E80..=0x2FFF   // CJK radicals, Kangxi radicals, ideographic description
        | 0x3000..=0x303F // CJK symbols and punctuation
        | 0x3040..=0x30FF // Hiragana and Katakana
        | 0x3100..=0x312F // Bopomofo
        | 0x3130..=0x318F // Hangul compatibility Jamo
        | 0x31C0..=0x31EF // CJK strokes
        | 0x31F0..=0x31FF // Katakana phonetic extensions
        | 0x3200..=0x32FF // Enclosed CJK letters and months
        | 0x3400..=0x4DBF // Unified ideographs extension A
        | 0x4E00..=0x9FFF // Unified ideographs
        | 0xA960..=0xA97F // Hangul Jamo extended-A
        | 0xAC00..=0xD7FF // Hangul syllables
        | 0xF900..=0xFAFF // CJK compatibility ideographs
        | 0xFE30..=0xFE4F // CJK compatibility forms
        | 0xFF00..=0xFFEF // Fullwidth and halfwidth forms
        | 0x20000..=0x2FA1F // Extensions B-F and compatibility supplement
        | 0x30000..=0x323AF // Extensions G-H
    )
}

/// Whether `c` is a combining mark that must stay with its base character.
fn is_combining(c: char) -> bool {
    matches!(c as u32,
        0x0300..=0x036F
        | 0x1AB0..=0x1AFF
        | 0x1DC0..=0x1DFF
        | 0x20D0..=0x20FF
        | 0x3099..=0x309A // Kana voiced sound marks
        | 0xFE00..=0xFE0F // Variation selectors
        | 0xFE20..=0xFE2F
        | 0xE0100..=0xE01EF
    )
}

/// Whether `c` may start a line (kinsoku "no line start" set).
pub fn may_start_line(c: char) -> bool {
    !in_set(NO_START, c)
}

/// Whether `c` may end a line (kinsoku "no line end" set).
pub fn may_end_line(c: char) -> bool {
    !in_set(NO_END, c)
}

/// Whether a line may break between `prev` and `next`.
///
/// This is a UAX #14 subset for the scripts ROSM ships: the East Asian
/// ideographic rule plus basic kinsoku, while Latin words and numbers stay
/// whole.
pub fn can_break_between(prev: char, next: char) -> bool {
    if matches!(prev, '\n' | '\r') || matches!(next, '\n' | '\r') {
        return false; // explicit line breaks are handled by the caller
    }
    if prev == BREAK || next == BREAK {
        return false;
    }
    if next.is_whitespace() {
        return false; // the break goes after the space, not before it
    }
    if is_combining(prev) || is_combining(next) {
        return false;
    }
    if in_set(NO_START, next) {
        return false; // no line start before closing punctuation or small kana
    }
    if prev.is_whitespace() {
        return true;
    }
    if in_set(NO_END, prev) {
        return false; // no line end after an opening bracket
    }
    if is_cjk(prev) && is_cjk(next) {
        return true;
    }
    if is_cjk(prev) != is_cjk(next) {
        // A CJK character separates words: the Latin/number side may be a
        // whole word, but the boundary itself is a valid break.
        return true;
    }
    // Both sides are non-CJK: keep Latin words, numbers and identifiers whole.
    if prev.is_alphanumeric() && next.is_alphanumeric() {
        return false;
    }
    if (prev == '\'' || next == '\'') && prev.is_alphanumeric() != next.is_alphanumeric() {
        return false; // don't split "don't" or a plural possessive
    }
    if prev == '-' {
        return !next.is_ascii_digit(); // "state-of-the-art" may break; "-42" may not
    }
    // A break after sentence punctuation is only useful when a word follows.
    matches!(prev, '.' | ',' | ';' | ':' | '!' | '?') && !next.is_alphanumeric()
}

/// Byte offsets in `text` where a line may break, before the character at
/// that offset.
pub fn break_opportunities(text: &str) -> Vec<usize> {
    let mut out = Vec::new();
    let mut prev: Option<char> = None;
    for (index, c) in text.char_indices() {
        if let Some(previous) = prev
            && can_break_between(previous, c)
        {
            out.push(index);
        }
        prev = Some(c);
    }
    out
}

/// Whether `text` contains a CJK character.
pub fn contains_cjk(text: &str) -> bool {
    text.chars().any(is_cjk)
}

/// `text` with a U+200B break opportunity at every allowed position.
///
/// The zero-width spaces are invisible and only guide the wrapper; callers
/// that need the plain text (copying, searching) keep the original.
pub fn insert_breaks(text: &str) -> Cow<'_, str> {
    if !contains_cjk(text) {
        return Cow::Borrowed(text);
    }
    let opportunities = break_opportunities(text);
    if opportunities.is_empty() {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len() + opportunities.len() * BREAK.len_utf8());
    let mut last = 0;
    for index in opportunities {
        out.push_str(&text[last..index]);
        out.push(BREAK);
        last = index;
    }
    out.push_str(&text[last..]);
    Cow::Owned(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn breaks(text: &str) -> Vec<usize> {
        break_opportunities(text)
    }

    fn has_break_before(text: &str, needle: &str) -> bool {
        let at = text.find(needle).expect("needle in text");
        breaks(text).contains(&at)
    }

    #[test]
    fn kinsoku_forbids_a_line_start_before_closing_punctuation() {
        for text in ["文字。", "文字、", "文字）", "文字」", "文字！"] {
            assert!(!has_break_before(text, text.chars().last().unwrap().to_string().as_str()), "{text}");
        }
        assert_eq!(can_break_between('字', '。'), false);
        assert_eq!(can_break_between('。', '字'), true);
        assert_eq!(can_break_between('字', '、'), false);
        assert_eq!(can_break_between('字', '）'), false);
    }

    #[test]
    fn kinsoku_forbids_a_line_end_after_opening_punctuation() {
        for open in ['（', '「', '『', '【'] {
            assert_eq!(can_break_between(open, '字'), false);
            assert_eq!(can_break_between('字', open), true);
        }
    }

    #[test]
    fn a_space_does_not_override_kinsoku() {
        assert_eq!(can_break_between(' ', '。'), false);
        assert_eq!(can_break_between(' ', '、'), false);
        assert_eq!(can_break_between(' ', '字'), true);
    }

    #[test]
    fn latin_words_and_numbers_stay_whole() {
        assert_eq!(can_break_between('4', '2'), false);
        assert_eq!(can_break_between('a', 'b'), false);
        assert_eq!(can_break_between('a', '1'), false);
        let text = "answer 42";
        let second = text.find('2').unwrap();
        assert!(!breaks(text).contains(&second), "{:?}", breaks(text));
        // The CJK/number boundary does break.
        assert!(has_break_before("答案42个", "42"));
        assert!(has_break_before("答案42个", "个"));
        assert!(!has_break_before("答案42个", "2"));
    }

    #[test]
    fn mixed_text_breaks_between_cjk_and_latin() {
        let text = "答案 42 个";
        assert!(has_break_before(text, "42"));
        assert!(has_break_before(text, "个"));
        assert!(!has_break_before(text, "2"));
        let inserted = insert_breaks(text);
        assert_eq!(inserted.replace(BREAK, ""), text);
        assert!(inserted.contains('\u{200B}'));
    }

    #[test]
    fn japanese_breaks_between_kana_and_kanji() {
        let text = "東京都のひらがな";
        let positions = breaks(text);
        // Between 東|京, 京|都, 都|の, の|ひ, ひ|ら ...
        for pair in ["京", "都", "の", "ひ", "ら"] {
            assert!(has_break_before(text, pair), "no break before {pair} in {text}");
        }
        let _ = positions;
    }

    #[test]
    fn hangul_breaks_between_syllables() {
        assert_eq!(can_break_between('서', '울'), true);
    }

    #[test]
    fn latin_only_text_has_no_opportunities() {
        // Only the spaces are break opportunities; no word is split.
        let text = "plain ASCII text";
        let expected: Vec<usize> = text
            .char_indices()
            .filter(|(_, c)| *c == ' ')
            .map(|(index, c)| index + c.len_utf8())
            .collect();
        assert_eq!(breaks(text), expected);
        assert!(matches!(insert_breaks(text), Cow::Borrowed(_)));
    }

    #[test]
    fn inserted_breaks_are_exactly_the_opportunities() {
        let text = "北京市朝阳区建国路88号";
        let inserted = insert_breaks(text);
        let count = inserted.chars().filter(|c| *c == BREAK).count();
        assert_eq!(count, breaks(text).len());
        assert_eq!(inserted.replace(BREAK, ""), text);
    }
}
