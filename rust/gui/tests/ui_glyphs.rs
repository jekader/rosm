//! Guards the UI text against tofu boxes.
//!
//! The bundled fonts are Ubuntu-Light (proportional), Hack (monospace), a
//! small icon font and the Noto fallback faces for Hebrew, Arabic and CJK.
//! Anything outside their coverage renders as an empty box,
//! which is how the merge window's `→` arrows once looked. [`ui_strings`]
//! scans every string literal in the production UI sources and rejects
//! characters outside [`SAFE`]: printable ASCII plus the documented
//! [`ALLOWED_EXTRA`] list. [`allowed_extra_renders`] proves that list is
//! actually covered by the bundled proportional font, so the two tests cannot
//! drift apart.

use std::path::{Path, PathBuf};

/// Non-ASCII characters the UI may use, with the reason each is safe.
///
/// - `… · – — × ° • © ≈`: typography the Ubuntu-Light font covers.
/// - `ç ñ é ê`: accented letters in the language names shown in Preferences
///   (Français, Español, Português).
/// - `Руский`: Cyrillic letters of the Russian language name shown in
///   Preferences (Русский).
/// - `ß ä ö ü`: accented letters that can appear in English UI strings that
///   quote German names; Ubuntu-Light covers them.
/// - `עברית العربية`: the Hebrew and Arabic language names in the picker,
///   covered by the bundled Noto fallback faces.
/// - `简体中文 繁體中文 日本語`: the Chinese and Japanese language names in
///   the picker, covered by the bundled Noto Sans CJK face.
/// - `↑←→`: navigation arrows of the in-app file selector (the default emoji
///   icons were replaced because they were not covered), from Ubuntu-Light.
const ALLOWED_EXTRA: &str = "…·–—×°•©≈çñéêРускийßäöüעבריתالعربية简体中文繁體日本語↑←→";

/// Non-ASCII characters the UI draws in the monospace font (Hack) only, with
/// the reason each is safe.
///
/// The relation editor's direction column is monospace: `↓`/`↑` mark a way
/// traversed forward/backward, `↺`/`↻` a roundabout, `✓` a correct route order
/// and `⋯` the row's more-actions menu. [`monospace_extra_renders`] proves Hack
/// covers them.
const MONOSPACE_EXTRA: &str = "↓↑↺↻✓⋯";

/// Printable ASCII is always allowed; control characters are not rendered as
/// glyphs (they only appear in protocol strings such as `Exif\0\0`); everything
/// else must be documented.
fn is_safe(c: char) -> bool {
    c.is_control()
        || (' '..='~').contains(&c)
        || ALLOWED_EXTRA.contains(c)
        || MONOSPACE_EXTRA.contains(c)
}

/// Adds the bundled Hebrew, Arabic and CJK faces to an egui context, exactly
/// as the application's theme does at startup.
fn install_script_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert(
        "noto_hebrew".to_owned(),
        std::sync::Arc::new(egui::FontData::from_static(include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/fonts/NotoSansHebrew.ttf"
        )))),
    );
    fonts.font_data.insert(
        "noto_arabic".to_owned(),
        std::sync::Arc::new(egui::FontData::from_static(include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/fonts/NotoSansArabic.ttf"
        )))),
    );
    fonts.font_data.insert(
        "noto_cjk".to_owned(),
        std::sync::Arc::new(egui::FontData::from_static(include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/fonts/NotoSansCJKsc-Regular.otf"
        )))),
    );
    for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
        if let Some(list) = fonts.families.get_mut(&family) {
            list.push("noto_hebrew".to_owned());
            list.push("noto_arabic".to_owned());
            list.push("noto_cjk".to_owned());
        }
    }
    ctx.set_fonts(fonts);
}

#[test]
fn ui_strings_use_only_font_safe_characters() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    collect_rust_files(&root, &mut files);
    assert!(
        !files.is_empty(),
        "no source files found under {}",
        root.display()
    );

    let mut problems = Vec::new();
    for path in files {
        let source = std::fs::read_to_string(&path)
            .unwrap_or_else(|error| panic!("could not read {}: {error}", path.display()));
        for literal in ui_strings(&source) {
            for (line, text) in literal.lines_with_numbers(&source) {
                for c in text.chars().filter(|c| !is_safe(*c)) {
                    problems.push(format!(
                        "{}:{}: U+{:04X} {c:?} in {text:?}",
                        path.display(),
                        line,
                        c as u32
                    ));
                }
            }
        }
    }
    problems.sort();
    problems.dedup();
    assert!(
        problems.is_empty(),
        "UI strings use characters the bundled font cannot render \
         (add them to ALLOWED_EXTRA only if the font has them):\n{}",
        problems.join("\n")
    );
}

#[test]
fn allowed_extra_renders() {
    let ctx = egui::Context::default();
    install_script_fonts(&ctx);
    let font = egui::FontId::new(14.5, egui::FontFamily::Proportional);
    let missing: String = ctx.fonts_mut(|fonts| {
        ALLOWED_EXTRA
            .chars()
            .filter(|c| !fonts.has_glyph(&font, *c))
            .collect()
    });
    assert!(
        missing.is_empty(),
        "ALLOWED_EXTRA lists characters the bundled font does not have: {missing:?}"
    );
}

#[test]
fn monospace_extra_renders() {
    let ctx = egui::Context::default();
    install_script_fonts(&ctx);
    let font = egui::FontId::new(14.5, egui::FontFamily::Monospace);
    let missing: String = ctx.fonts_mut(|fonts| {
        MONOSPACE_EXTRA
            .chars()
            .filter(|c| !fonts.has_glyph(&font, *c))
            .collect()
    });
    assert!(
        missing.is_empty(),
        "MONOSPACE_EXTRA lists characters the bundled monospace font does not have: {missing:?}"
    );
    // `✓` and `⋯` are also drawn outside the monospace cells, so the
    // proportional face must cover them too.
    let proportional = egui::FontId::new(14.5, egui::FontFamily::Proportional);
    let missing: String = ctx.fonts_mut(|fonts| {
        "✓⋯"
            .chars()
            .filter(|c| !fonts.has_glyph(&proportional, *c))
            .collect()
    });
    assert!(
        missing.is_empty(),
        "the bundled proportional font does not have: {missing:?}"
    );
}

#[test]
fn cjk_place_names_render() {
    // OSM names are arbitrary: a Chinese, Japanese or Korean place name in a
    // label must come from the bundled pan-CJK face, never a tofu box.
    let ctx = egui::Context::default();
    install_script_fonts(&ctx);
    let font = egui::FontId::new(14.5, egui::FontFamily::Proportional);
    for name in ["北京市", "東京都", "서울", "大阪市", "臺北市"] {
        let missing: String = ctx.fonts_mut(|fonts| {
            name.chars()
                .filter(|c| !fonts.has_glyph(&font, *c))
                .collect()
        });
        assert!(
            missing.is_empty(),
            "{name:?} has characters the bundled font does not have: {missing:?}"
        );
    }
}

/// One scanned string literal, kept together with its offset in the source so
/// the failure message can point at the line.
struct Literal {
    offset: usize,
    text: String,
}

impl Literal {
    fn lines_with_numbers<'a>(&'a self, source: &'a str) -> impl Iterator<Item = (usize, &'a str)> {
        let start_line = source[..self.offset].matches('\n').count() + 1;
        self.text
            .lines()
            .enumerate()
            .map(move |(index, line)| (start_line + index, line))
    }
}

fn collect_rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_rust_files(&path, out);
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            out.push(path);
        }
    }
}

/// Extracts the ordinary string literals from Rust source, skipping comments,
/// char literals, raw strings and `#[cfg(test)]` items.
fn ui_strings(source: &str) -> Vec<Literal> {
    let bytes: Vec<char> = source.chars().collect();
    let mut literals = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        // Line and block comments (block comments nest in Rust).
        if c == '/' && bytes.get(i + 1) == Some(&'/') {
            while i < bytes.len() && bytes[i] != '\n' {
                i += 1;
            }
            continue;
        }
        if c == '/' && bytes.get(i + 1) == Some(&'*') {
            let mut depth = 1;
            i += 2;
            while i < bytes.len() && depth > 0 {
                if bytes[i] == '/' && bytes.get(i + 1) == Some(&'*') {
                    depth += 1;
                    i += 2;
                } else if bytes[i] == '*' && bytes.get(i + 1) == Some(&'/') {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            continue;
        }
        // A `#[cfg(test)]` item is test code: skip the whole item.
        if c == '#' && starts_with(&bytes, i, "#[cfg(test)]") {
            i += "#[cfg(test)]".chars().count();
            i = skip_item(&bytes, i);
            continue;
        }
        // Raw strings: r"..." or r#"..."#.
        if c == 'r' && matches!(bytes.get(i + 1), Some('"') | Some('#')) {
            let mut hashes = 0;
            let mut j = i + 1;
            while bytes.get(j) == Some(&'#') {
                hashes += 1;
                j += 1;
            }
            if bytes.get(j) == Some(&'"') {
                j += 1;
                let start = j;
                while j < bytes.len() {
                    if bytes[j] == '"' && (0..hashes).all(|k| bytes.get(j + 1 + k) == Some(&'#')) {
                        literals.push(Literal {
                            offset: char_offset(source, start),
                            text: bytes[start..j].iter().collect(),
                        });
                        j += 1 + hashes;
                        break;
                    }
                    j += 1;
                }
                i = j;
                continue;
            }
        }
        // Ordinary string literals, including byte strings b"...".
        if c == '"' {
            let mut j = i + 1;
            let mut text = String::new();
            while j < bytes.len() {
                match bytes[j] {
                    '\\' => {
                        if let Some(escaped) = bytes.get(j + 1) {
                            match escaped {
                                'n' => text.push('\n'),
                                't' => text.push('\t'),
                                'r' => text.push('\r'),
                                '0' => text.push('\0'),
                                'u' => {
                                    // \u{XXXX}: keep the character itself.
                                    if bytes.get(j + 2) == Some(&'{') {
                                        let mut k = j + 3;
                                        let mut digits = String::new();
                                        while k < bytes.len() && bytes[k] != '}' {
                                            digits.push(bytes[k]);
                                            k += 1;
                                        }
                                        if let Some(c) = u32::from_str_radix(&digits, 16)
                                            .ok()
                                            .and_then(char::from_u32)
                                        {
                                            text.push(c);
                                        }
                                        j = k + 1;
                                        continue;
                                    }
                                }
                                '\n' => {
                                    // A backslash-newline swallows the newline
                                    // and the following indentation.
                                    j += 2;
                                    while j < bytes.len() && bytes[j].is_whitespace() {
                                        j += 1;
                                    }
                                    continue;
                                }
                                other => text.push(*other),
                            }
                            j += 2;
                        } else {
                            j += 1;
                        }
                    }
                    '"' => break,
                    other => {
                        text.push(other);
                        j += 1;
                    }
                }
            }
            literals.push(Literal {
                offset: char_offset(source, i),
                text,
            });
            i = j + 1;
            continue;
        }
        // Char literals: 'x', '\n', '\u{...}'. Anything else with a quote is a
        // lifetime and is skipped one character at a time.
        if c == '\'' {
            if bytes.get(i + 1) == Some(&'\\') {
                if let Some(end) = bytes[i + 2..].iter().position(|c| *c == '\'') {
                    i += 3 + end;
                    continue;
                }
            } else if bytes.get(i + 2) == Some(&'\'') {
                i += 3;
                continue;
            }
        }
        i += 1;
    }
    literals
}

fn starts_with(chars: &[char], at: usize, needle: &str) -> bool {
    needle
        .chars()
        .enumerate()
        .all(|(k, c)| chars.get(at + k) == Some(&c))
}

/// Skips one item after an attribute: to its matching `}` for blocks, or past
/// its `;` for statements.
fn skip_item(chars: &[char], mut i: usize) -> usize {
    while i < chars.len() {
        match chars[i] {
            ';' => return i + 1,
            '{' => {
                let mut depth = 1;
                i += 1;
                while i < chars.len() && depth > 0 {
                    match chars[i] {
                        '{' => depth += 1,
                        '}' => depth -= 1,
                        _ => {}
                    }
                    i += 1;
                }
                return i;
            }
            _ => i += 1,
        }
    }
    i
}

fn char_offset(source: &str, char_index: usize) -> usize {
    source
        .char_indices()
        .nth(char_index)
        .map(|(offset, _)| offset)
        .unwrap_or(source.len())
}

#[test]
fn shipped_catalogs_use_only_renderable_characters() {
    // The catalogs are data loaded at runtime, so `ui_strings` never sees
    // them: every character a translation uses must still have a glyph in
    // the bundled proportional font, or the UI shows a tofu box.
    let ctx = egui::Context::default();
    install_script_fonts(&ctx);
    let font = egui::FontId::new(14.5, egui::FontFamily::Proportional);
    let lang_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("lang");
    let mut problems = Vec::new();
    let mut catalogs = 0;
    for entry in std::fs::read_dir(&lang_dir)
        .unwrap_or_else(|error| panic!("cannot read {}: {error}", lang_dir.display()))
        .flatten()
    {
        let path = entry.path();
        if path.extension().is_none_or(|extension| extension != "lang") {
            continue;
        }
        catalogs += 1;
        let text = std::fs::read_to_string(&path)
            .unwrap_or_else(|error| panic!("cannot read {}: {error}", path.display()));
        for (line, content) in text.lines().enumerate() {
            for c in content.chars().filter(|c| !c.is_control()) {
                let missing = ctx.fonts_mut(|fonts| !fonts.has_glyph(&font, c));
                if missing {
                    problems.push(format!(
                        "{}:{}: U+{:04X} {c:?}",
                        path.display(),
                        line + 1,
                        c as u32
                    ));
                }
            }
        }
    }
    assert!(catalogs > 0, "no catalogs found under {}", lang_dir.display());
    problems.sort();
    problems.dedup();
    assert!(
        problems.is_empty(),
        "catalogs use characters the bundled font cannot render:\n{}",
        problems.join("\n")
    );
}
