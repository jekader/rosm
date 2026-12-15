//! Bidi ordering for the RTL interface.
//!
//! `epaint` 0.38 shapes each font run with `harfrust` (HarfBuzz), so Arabic
//! joining forms and lam-alef ligatures are correct, but it has no Unicode
//! bidi algorithm: runs stay in logical order and each run's direction is
//! guessed from its own text. This module implements the subset of UAX #9 the
//! UI needs (paragraph level, weak and neutral resolution, implicit levels,
//! L2 reordering, L4 mirroring) and returns the run order `epaint` should
//! receive.
//!
//! The one concession to the shaper: a maximal Hebrew/Arabic letter run at an
//! odd level is handed back in *logical* order. `harfrust` reverses such a run
//! itself, so reversing it here as well would cancel out. Neutral text,
//! numbers and punctuation keep the bidi result, and every RTL run of those
//! is laid out left to right by the shaper, which is what we want.
//!
//! Explicit embeddings are supported for the LRE/RLE/LRO/RLO/PDF controls;
//! isolate controls are treated as ordinary neutral characters, which is
//! enough for the catalogs and the UI strings (they carry no isolates).

use std::cell::Cell;

use crate::i18n::{Direction, Language};

thread_local! {
    /// A forced direction for the next frame (Preferences → Direction),
    /// `None` means follow the language. Thread-local keeps parallel tests
    /// independent.
    static BASE_OVERRIDE: Cell<Option<Direction>> = const { Cell::new(None) };
    /// The direction the current frame resolved to, for layout helpers that
    /// do not have the language at hand.
    static CURRENT_DIRECTION: Cell<Option<Direction>> = const { Cell::new(None) };
}

/// Forces the base direction used by [`Language::t`](Language::t) and the
/// layout helpers until it is reset. The app sets it once per frame from the
/// persisted preference; `None` follows the active language.
pub fn set_base_direction(direction: Option<Direction>) {
    BASE_OVERRIDE.with(|cell| cell.set(direction));
}

/// Records the direction the current frame lays out in.
pub fn set_current_direction(direction: Direction) {
    CURRENT_DIRECTION.with(|cell| cell.set(Some(direction)));
}

/// The direction of the current frame (LTR when nothing set one).
pub fn current_direction() -> Direction {
    CURRENT_DIRECTION.with(Cell::get).unwrap_or_default()
}

/// The base direction for `language`, honouring a forced override.
pub fn base_direction(language: Language) -> Direction {
    BASE_OVERRIDE
        .with(Cell::get)
        .unwrap_or_else(|| language.direction())
}

/// The bidi character type used by the algorithm (UAX #9).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Class {
    L,
    R,
    Al,
    En,
    Es,
    Et,
    An,
    Cs,
    Nsm,
    Bn,
    B,
    S,
    Ws,
    On,
    Lre,
    Rle,
    Lro,
    Rlo,
    Pdf,
}

fn class_of(c: char) -> Class {
    let cp = c as u32;
    match c {
        '\u{0}'..='\u{8}' | '\u{0E}'..='\u{1B}' => Class::Bn,
        '\u{9}' => Class::S,
        '\n' | '\r' | '\u{2029}' => Class::B,
        '\u{0C}' => Class::Ws,
        ' ' | '\u{1680}' | '\u{2000}'..='\u{200A}' | '\u{2028}' | '\u{205F}' | '\u{3000}' => {
            Class::Ws
        }
        '\u{200E}' => Class::L,
        '\u{200F}' => Class::R,
        '\u{061C}' => Class::Al,
        '\u{200B}'..='\u{200D}' | '\u{2060}'..='\u{2064}' => Class::Bn,
        '\u{202A}' => Class::Lre,
        '\u{202B}' => Class::Rle,
        '\u{202C}' => Class::Pdf,
        '\u{202D}' => Class::Lro,
        '\u{202E}' => Class::Rlo,
        _ if c.is_ascii_digit() => Class::En,
        _ if c.is_ascii_alphabetic() => Class::L,
        _ if c.is_ascii() => match c {
            '+' | '-' => Class::Es,
            '$' | '%' | '#' => Class::Et,
            ',' | '.' | '/' | ':' => Class::Cs,
            _ => Class::On,
        },
        // Hebrew: letters are R, combining marks are NSM.
        '\u{0591}'..='\u{05BD}' | '\u{05BF}' | '\u{05C1}'..='\u{05C2}' | '\u{05C4}'..='\u{05C5}'
        | '\u{05C7}' => Class::Nsm,
        '\u{0590}'..='\u{05FF}' | '\u{FB1D}'..='\u{FB4F}' => {
            if cp == 0x05BE || cp == 0x05C0 || cp == 0x05C3 || cp == 0x05C6 || cp == 0x05F3
                || cp == 0x05F4
            {
                Class::R
            } else {
                Class::R
            }
        }
        // Arabic-Indic digits are AN, Arabic letters AL, marks NSM.
        '\u{0660}'..='\u{0669}' | '\u{06F0}'..='\u{06F9}' => Class::An,
        '\u{0610}'..='\u{061A}' | '\u{064B}'..='\u{065F}' | '\u{0670}' | '\u{06D6}'..='\u{06ED}'
        | '\u{08D3}'..='\u{08E1}' => Class::Nsm,
        '\u{0600}'..='\u{06FF}' | '\u{0750}'..='\u{077F}' | '\u{08A0}'..='\u{08FF}'
        | '\u{FB50}'..='\u{FDFF}' | '\u{FE70}'..='\u{FEFF}' => Class::Al,
        _ if c.is_alphabetic() => Class::L,
        _ => Class::On,
    }
}

/// The strong direction a class contributes to the neutral resolution.
fn strong_dir(class: Class) -> Option<Class> {
    match class {
        Class::L => Some(Class::L),
        Class::R | Class::Al | Class::En | Class::An => Some(Class::R),
        _ => None,
    }
}

fn is_neutral(class: Class) -> bool {
    matches!(class, Class::B | Class::S | Class::Ws | Class::On)
}

/// Characters the shaper reverses as part of an RTL font run: Hebrew and
/// Arabic letters, their combining marks and the R/AL punctuation inside the
/// same script blocks. Digits and common punctuation are excluded: they fall
/// back to the Latin font and are shaped left to right.
fn is_rtl_shaped(c: char) -> bool {
    matches!(class_of(c), Class::R | Class::Al | Class::Nsm)
        && matches!(
            c,
            '\u{0590}'..='\u{05FF}'
                | '\u{0600}'..='\u{06FF}'
                | '\u{0750}'..='\u{077F}'
                | '\u{08A0}'..='\u{08FF}'
                | '\u{FB1D}'..='\u{FDFF}'
                | '\u{FE70}'..='\u{FEFF}'
        )
}

/// The next greater even/odd embedding level (UAX #9 X2/X3).
fn next_even(level: u8) -> u8 {
    (level + 2) & !1
}
fn next_odd(level: u8) -> u8 {
    (level + 1) | 1
}

/// Resolves the embedding levels of every character.
fn levels(chars: &[char], base: Direction) -> Vec<u8> {
    let paragraph: u8 = if base.is_rtl() { 1 } else { 0 };
    let mut classes: Vec<Class> = chars.iter().map(|c| class_of(*c)).collect();
    let mut levels = vec![paragraph; chars.len()];
    let mut stack: Vec<(u8, Option<Class>)> = vec![(paragraph, None)];
    let mut overflow_isolate = 0usize;
    let mut overflow_embedding = 0usize;
    let mut valid_isolate = 0usize;

    for i in 0..classes.len() {
        let class = classes[i];
        let (level, override_class) = *stack.last().unwrap();
        levels[i] = level;
        match class {
            Class::Rle | Class::Lre | Class::Rlo | Class::Lro => {
                let new_level = match class {
                    Class::Rle | Class::Rlo => next_odd(level),
                    _ => next_even(level),
                };
                if new_level <= 125 && overflow_isolate == 0 && overflow_embedding == 0 {
                    let override_class = match class {
                        Class::Rlo => Some(Class::R),
                        Class::Lro => Some(Class::L),
                        _ => None,
                    };
                    stack.push((new_level, override_class));
                } else if overflow_isolate == 0 {
                    overflow_embedding += 1;
                }
                classes[i] = Class::Bn;
            }
            Class::Pdf => {
                if overflow_isolate > 0 {
                    // nothing
                } else if overflow_embedding > 0 {
                    overflow_embedding -= 1;
                } else if stack.len() > 1 {
                    stack.pop();
                }
                classes[i] = Class::Bn;
            }
            _ => {
                if let Some(forced) = override_class {
                    classes[i] = forced;
                }
            }
        }
        let _ = (overflow_isolate, valid_isolate);
    }

    // W1: a combining mark takes the class of the character before it.
    let mut previous = Class::On;
    for class in &mut classes {
        if *class == Class::Nsm {
            *class = previous;
        } else if *class != Class::Bn {
            previous = *class;
        }
    }

    // W2: EN after an AL strong type becomes AN.
    let mut previous_strong = if base.is_rtl() { Class::R } else { Class::L };
    for class in &mut classes {
        match *class {
            Class::L | Class::R | Class::Al => previous_strong = *class,
            Class::En if previous_strong == Class::Al => *class = Class::An,
            _ => {}
        }
    }

    // W3: AL becomes R.
    for class in &mut classes {
        if *class == Class::Al {
            *class = Class::R;
        }
    }

    // W4: a separator between two numbers takes the number's class.
    for i in 1..classes.len().saturating_sub(1) {
        let (previous, current, next) = (classes[i - 1], classes[i], classes[i + 1]);
        if current == Class::Es && previous == Class::En && next == Class::En {
            classes[i] = Class::En;
        }
        if current == Class::Cs {
            if previous == Class::En && next == Class::En {
                classes[i] = Class::En;
            } else if previous == Class::An && next == Class::An {
                classes[i] = Class::An;
            }
        }
    }

    // W5: a European terminator next to EN becomes EN.
    let mut i = 0;
    while i < classes.len() {
        if classes[i] == Class::Et {
            let start = i;
            while i < classes.len() && classes[i] == Class::Et {
                i += 1;
            }
            let before = start > 0 && classes[start - 1] == Class::En;
            let after = i < classes.len() && classes[i] == Class::En;
            if before || after {
                for class in &mut classes[start..i] {
                    *class = Class::En;
                }
            }
        } else {
            i += 1;
        }
    }

    // W6: remaining separators and terminators are neutral.
    for class in &mut classes {
        if matches!(*class, Class::Es | Class::Et | Class::Cs) {
            *class = Class::On;
        }
    }

    // W7: EN after an L strong type becomes L.
    let mut previous_strong = if base.is_rtl() { Class::R } else { Class::L };
    for class in &mut classes {
        match *class {
            Class::L | Class::R => previous_strong = *class,
            Class::En if previous_strong == Class::L => *class = Class::L,
            _ => {}
        }
    }

    // N1/N2: neutral sequences take the surrounding direction, or the
    // embedding direction when the two sides disagree.
    let mut i = 0;
    while i < classes.len() {
        if !is_neutral(classes[i]) {
            i += 1;
            continue;
        }
        let start = i;
        while i < classes.len() && is_neutral(classes[i]) {
            i += 1;
        }
        let before = if start == 0 {
            if base.is_rtl() { Some(Class::R) } else { Some(Class::L) }
        } else {
            strong_dir(classes[start - 1])
        };
        let after = if i == classes.len() {
            if base.is_rtl() { Some(Class::R) } else { Some(Class::L) }
        } else {
            strong_dir(classes[i])
        };
        let resolved = match (before, after) {
            (Some(a), Some(b)) if a == b => a,
            _ => {
                if levels[start] % 2 == 0 {
                    Class::L
                } else {
                    Class::R
                }
            }
        };
        for class in &mut classes[start..i] {
            *class = resolved;
        }
    }

    // I1/I2: implicit levels.
    for (level, class) in levels.iter_mut().zip(&classes) {
        if *level % 2 == 0 {
            match class {
                Class::R => *level += 1,
                Class::An | Class::En => *level += 2,
                _ => {}
            }
        } else {
            match class {
                Class::L | Class::En | Class::An => *level += 1,
                _ => {}
            }
        }
    }

    // L1: trailing whitespace and separators return to the paragraph level.
    let mut reset = true;
    for i in (0..levels.len()).rev() {
        match classes[i] {
            Class::B | Class::S => {
                levels[i] = paragraph;
                reset = true;
            }
            Class::Ws if reset => levels[i] = paragraph,
            _ => reset = false,
        }
    }
    levels
}

/// Reorders `text` for display: UAX #9 L2 run order, with Hebrew/Arabic
/// letter runs left in logical order for `harfrust` to reverse itself.
pub fn visual(text: &str, base: Direction) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.is_empty() {
        return String::new();
    }
    let levels = levels(&chars, base);
    let max_level = levels.iter().copied().max().unwrap_or(0);
    let lowest_odd = levels
        .iter()
        .copied()
        .filter(|level| level % 2 == 1)
        .min()
        .unwrap_or(max_level + 1);
    let mut order: Vec<usize> = (0..chars.len()).collect();
    if lowest_odd <= max_level {
        for level in (lowest_odd..=max_level).rev() {
            let mut start = 0;
            while start < order.len() {
                if levels[order[start]] < level {
                    start += 1;
                    continue;
                }
                let mut end = start;
                while end < order.len() && levels[order[end]] >= level {
                    end += 1;
                }
                order[start..end].reverse();
                start = end;
            }
        }
    }

    // Put RTL script runs back into logical order: the shaper reverses them.
    let mut at = 0;
    while at < order.len() {
        if levels[order[at]] % 2 == 1 && is_rtl_shaped(chars[order[at]]) {
            let mut end = at;
            while end < order.len()
                && levels[order[end]] % 2 == 1
                && is_rtl_shaped(chars[order[end]])
            {
                end += 1;
            }
            order[at..end].reverse();
            at = end;
        } else {
            at += 1;
        }
    }

    order
        .iter()
        .map(|&index| {
            let c = chars[index];
            // L4: mirror paired punctuation at odd levels.
            if levels[index] % 2 == 1 {
                mirror(c)
            } else {
                c
            }
        })
        .collect()
}

/// Mirrored counterpart of the common paired punctuation (UAX #9 L4).
fn mirror(c: char) -> char {
    match c {
        '(' => ')',
        ')' => '(',
        '[' => ']',
        ']' => '[',
        '{' => '}',
        '}' => '{',
        '<' => '>',
        '>' => '<',
        '«' => '»',
        '»' => '«',
        '‹' => '›',
        '›' => '‹',
        '“' => '”',
        '”' => '“',
        '‘' => '’',
        '’' => '‘',
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rtl(text: &str) -> String {
        visual(text, Direction::Rtl)
    }
    fn ltr(text: &str) -> String {
        visual(text, Direction::Ltr)
    }

    #[test]
    fn mixed_direction_orders_like_the_unicode_bidi_algorithm() {
        // Base RTL: the whole line starts on the right. Latin words and the
        // number stay LTR inside it, and the Arabic run stays logical because
        // the shaper reverses it.
        let text = "wpt 1 - العربية 42";
        assert_eq!(rtl(text), "42 العربية - wpt 1");
        // Base LTR: the Arabic run and the number after it form one RTL
        // segment, so the number sits at its left end.
        assert_eq!(ltr(text), "wpt 1 - 42 العربية");
    }

    #[test]
    fn pure_rtl_and_ltr_strings_are_stable() {
        for text in ["Preferences", "Open file"] {
            assert_eq!(ltr(text), text, "LTR base must not reorder {text:?}");
            assert_eq!(rtl(text), text, "English is one LTR run: {text:?}");
        }
        // A pure RTL paragraph has no LTR island: the words end up in visual
        // order but each word stays logical for the shaper.
        assert_eq!(rtl("שלום עולם"), "עולם שלום");
        assert_eq!(ltr("שלום עולם"), "עולם שלום");
        assert_eq!(rtl("مرحبا بالعالم"), "بالعالم مرحبا");
    }

    #[test]
    fn latin_inside_hebrew_keeps_the_latin_run_intact() {
        // Visual (base RTL) is: 42, Hebrew, abc. The Hebrew run is handed
        // back logically; abc and 42 are already in their LTR order.
        assert_eq!(rtl("abc אבג 42"), "42 אבג abc");
    }

    #[test]
    fn numbers_and_placeholders_stay_in_ltr_order() {
        let text = "שמור {0} קבצים";
        let out = rtl(text);
        // The placeholder is a neutral/LTR island and must not be reversed.
        assert!(out.contains("{0}"), "{out:?}");
        assert!(!out.contains("}0{"), "{out:?}");
    }

    #[test]
    fn parentheses_mirror_at_odd_levels() {
        assert_eq!(rtl("(אבג)"), "(אבג)");
        // The Latin group moves to the left of the Hebrew run and keeps its
        // own LTR order, while the brackets mirror back to their logical form.
        assert_eq!(rtl("אבג (abc)"), "(abc) אבג");
    }
}
