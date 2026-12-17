//! The shell's string catalog and language selection.
//!
//! Every user-facing string is written in English in the source and looked up
//! with [`Language::t`]. A catalog only has to carry the strings a language
//! actually translates: a miss falls back to the English msgid, so a partial
//! catalog is always safe to ship.
//!
//! Catalogs live in `lang/<code>.lang`, one `msgid<TAB>msgstr` line per entry
//! (see [`Catalog::parse`]). `lang/en.lang` is the canonical list of msgids;
//! the other files are imported from JOSM's `.lang` files by
//! `tools/josm-translations` and translated by hand afterwards.
//!
//! The catalogs are compiled into the binary with `include_str!` and parsed on
//! first use into a static [`OnceLock`]. A [`Language`] is therefore a copyable
//! handle with no borrow of the UI state: it can be captured by a widget
//! closure while the rest of the app is mutably borrowed.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

/// Text direction of a language or of the whole interface.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Direction {
    /// Left to right, the default for every Latin/Cyrillic catalog.
    #[default]
    Ltr,
    /// Right to left, used by Hebrew and Arabic.
    Rtl,
}

impl Direction {
    /// The visual order for `direction`: right-to-left mirrors a row.
    pub fn is_rtl(self) -> bool {
        self == Self::Rtl
    }
}

/// The persisted direction preference: follow the language, or force one
/// direction for testing a layout.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DirectionPreference {
    #[default]
    Auto,
    Ltr,
    Rtl,
}

impl DirectionPreference {
    /// The choices shown in Preferences, in order.
    pub const ALL: [Self; 3] = [Self::Auto, Self::Ltr, Self::Rtl];

    /// Parses the stored value (`auto`, `ltr`, `rtl`); unknown values follow
    /// the language.
    pub fn from_setting(setting: &str) -> Self {
        match setting.trim().to_ascii_lowercase().as_str() {
            "ltr" => Self::Ltr,
            "rtl" => Self::Rtl,
            _ => Self::Auto,
        }
    }

    /// The value written to the config file.
    pub fn as_setting(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Ltr => "ltr",
            Self::Rtl => "rtl",
        }
    }

    /// The label shown in Preferences.
    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Automatic (follow the language)",
            Self::Ltr => "Left to right",
            Self::Rtl => "Right to left",
        }
    }

    /// The direction actually used: the forced one, or the language's own.
    pub fn resolve(self, language: Language) -> Direction {
        match self {
            Self::Auto => language.direction(),
            Self::Ltr => Direction::Ltr,
            Self::Rtl => Direction::Rtl,
        }
    }
}

/// One shipped catalog.
struct Definition {
    /// The stable config code, e.g. `de` or `pt_BR`.
    code: &'static str,
    /// The name shown in the language list, in that language.
    name: &'static str,
    /// The writing direction of the catalog's script.
    direction: Direction,
    /// The bundled catalog source.
    raw: &'static str,
    /// The bundled JOSM tagging-preset translation table, when JOSM ships a
    /// catalog for this language (`lang/presets/<code>.lang`).
    preset_raw: Option<&'static str>,
}

/// Every language whose catalog is compiled in. English comes first and is the
/// fallback for every miss.
static DEFINITIONS: &[Definition] = &[
    Definition {
        code: "en",
        name: "English",
        direction: Direction::Ltr,
        raw: include_str!("../lang/en.lang"),
        preset_raw: None,
    },
    Definition {
        code: "de",
        name: "Deutsch",
        direction: Direction::Ltr,
        raw: include_str!("../lang/de.lang"),
        preset_raw: Some(include_str!("../lang/presets/de.lang")),
    },
    Definition {
        code: "fr",
        name: "Français",
        direction: Direction::Ltr,
        raw: include_str!("../lang/fr.lang"),
        preset_raw: Some(include_str!("../lang/presets/fr.lang")),
    },
    Definition {
        code: "es",
        name: "Español",
        direction: Direction::Ltr,
        raw: include_str!("../lang/es.lang"),
        preset_raw: Some(include_str!("../lang/presets/es.lang")),
    },
    Definition {
        code: "nl",
        name: "Nederlands",
        direction: Direction::Ltr,
        raw: include_str!("../lang/nl.lang"),
        preset_raw: Some(include_str!("../lang/presets/nl.lang")),
    },
    Definition {
        code: "it",
        name: "Italiano",
        direction: Direction::Ltr,
        raw: include_str!("../lang/it.lang"),
        preset_raw: Some(include_str!("../lang/presets/it.lang")),
    },
    Definition {
        code: "pt_BR",
        name: "Português (Brasil)",
        direction: Direction::Ltr,
        raw: include_str!("../lang/pt_BR.lang"),
        preset_raw: Some(include_str!("../lang/presets/pt_BR.lang")),
    },
    Definition {
        code: "ru",
        name: "Русский",
        direction: Direction::Ltr,
        raw: include_str!("../lang/ru.lang"),
        preset_raw: Some(include_str!("../lang/presets/ru.lang")),
    },
    Definition {
        code: "he",
        name: "עברית",
        direction: Direction::Rtl,
        raw: include_str!("../lang/he.lang"),
        // JOSM ships no he.lang, so preset content falls back to English.
        preset_raw: None,
    },
    Definition {
        code: "ar",
        name: "العربية",
        direction: Direction::Rtl,
        raw: include_str!("../lang/ar.lang"),
        preset_raw: Some(include_str!("../lang/presets/ar.lang")),
    },
    Definition {
        code: "zh_CN",
        name: "简体中文",
        direction: Direction::Ltr,
        raw: include_str!("../lang/zh_CN.lang"),
        preset_raw: Some(include_str!("../lang/presets/zh_CN.lang")),
    },
    Definition {
        code: "zh_TW",
        name: "繁體中文",
        direction: Direction::Ltr,
        raw: include_str!("../lang/zh_TW.lang"),
        preset_raw: Some(include_str!("../lang/presets/zh_TW.lang")),
    },
    Definition {
        code: "ja",
        name: "日本語",
        direction: Direction::Ltr,
        raw: include_str!("../lang/ja.lang"),
        preset_raw: Some(include_str!("../lang/presets/ja.lang")),
    },
];

/// The setting that means "follow the desktop locale if a catalog matches".
pub const SYSTEM_SETTING: &str = "system";

static CATALOGS: [OnceLock<Catalog>; DEFINITIONS.len()] =
    [const { OnceLock::new() }; DEFINITIONS.len()];

/// The preset tables are parsed lazily and independently of the UI catalogs:
/// a language without a JOSM source simply has none.
static PRESET_CATALOGS: [OnceLock<Catalog>; DEFINITIONS.len()] =
    [const { OnceLock::new() }; DEFINITIONS.len()];

/// A parsed `msgid -> msgstr` table.
#[derive(Debug, Default)]
pub struct Catalog {
    entries: HashMap<String, String>,
}

impl Catalog {
    /// Parses the line-based catalog format.
    ///
    /// Blank lines and lines without a TAB separator are ignored, which also
    /// skips `#` comments. A line that starts with `#` but carries a TAB is an
    /// entry: long prose msgids (the bundled help pages) start with a Markdown
    /// heading. `\\`, `\t`, `\n` and `\r` are the only escapes.
    /// A duplicate msgid keeps its first translation, so a hand edit lower in
    /// the file cannot silently override the generated block.
    pub fn parse(raw: &str) -> Self {
        let mut entries = HashMap::new();
        for line in raw.lines() {
            let line = line.strip_suffix('\r').unwrap_or(line);
            if line.is_empty() {
                continue;
            }
            let Some((msgid, msgstr)) = split_unescaped_tab(line) else {
                continue;
            };
            let msgid = unescape(msgid);
            if msgid.is_empty() {
                continue;
            }
            entries.entry(msgid).or_insert_with(|| unescape(msgstr));
        }
        Self { entries }
    }

    /// The translation for `msgid`, if this catalog carries one.
    pub fn get(&self, msgid: &str) -> Option<&str> {
        self.entries.get(msgid).map(String::as_str)
    }

    /// The translation for `msgid`, or the English msgid on a miss.
    #[cfg(test)]
    pub fn translate<'a>(&'a self, msgid: &'a str) -> &'a str {
        self.get(msgid).unwrap_or(msgid)
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The msgids in a stable order, for tests.
    #[cfg(test)]
    pub fn msgids(&self) -> Vec<&str> {
        let mut ids: Vec<_> = self.entries.keys().map(String::as_str).collect();
        ids.sort_unstable();
        ids
    }
}

/// A copyable handle to one of the compiled-in catalogs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Language {
    index: usize,
}

impl Default for Language {
    fn default() -> Self {
        Self::english()
    }
}

impl Language {
    /// English: the fallback language and the canonical msgid list.
    pub const fn english() -> Self {
        Self { index: 0 }
    }

    fn from_index(index: usize) -> Self {
        Self {
            index: index.min(DEFINITIONS.len() - 1),
        }
    }

    /// Every shipped language, English first.
    pub fn all() -> impl Iterator<Item = Self> {
        (0..DEFINITIONS.len()).map(Self::from_index)
    }

    /// The language with this config code, ignoring case and `-`/`_`.
    pub fn from_code(code: &str) -> Option<Self> {
        let code = normalise_code(code);
        DEFINITIONS
            .iter()
            .position(|definition| normalise_code(definition.code) == code)
            .map(Self::from_index)
    }

    /// Resolves the stored preference: `system` (or an empty/unknown value)
    /// follows the desktop locale when a shipped catalog maps, otherwise
    /// English. A known code always wins.
    pub fn from_setting(setting: &str) -> Self {
        let setting = setting.trim();
        if setting.is_empty() || setting.eq_ignore_ascii_case(SYSTEM_SETTING) {
            Self::system_locale().unwrap_or(Self::english())
        } else {
            Self::from_code(setting).unwrap_or(Self::english())
        }
    }

    /// The desktop locale mapped to a shipped language, if one matches.
    pub fn system_locale() -> Option<Self> {
        for key in ["LC_ALL", "LC_MESSAGES", "LANG", "LANGUAGE"] {
            let Ok(value) = std::env::var(key) else {
                continue;
            };
            // `LANGUAGE` may hold a colon-separated priority list.
            for part in value.split(':') {
                if let Some(language) = locale_to_language(part) {
                    return Some(language);
                }
            }
        }
        None
    }

    /// The stable config code (`en`, `de`, `pt_BR`, ...).
    pub fn code(self) -> &'static str {
        DEFINITIONS[self.index].code
    }

    /// The language's own name (`Deutsch`, `Français`, ...).
    pub fn name(self) -> &'static str {
        DEFINITIONS[self.index].name
    }

    /// The writing direction of the language's script: Hebrew and Arabic are
    /// right to left, every other shipped catalog is left to right.
    pub fn direction(self) -> Direction {
        DEFINITIONS[self.index].direction
    }

    /// Whether the language is written right to left.
    pub fn is_rtl(self) -> bool {
        self.direction().is_rtl()
    }

    /// The `name:<code>` tag prefixes JOSM's `getLocalName` tries, most
    /// specific first, ending with the plain `name` tag. Mirrors
    /// `LanguageInfo.getOSMLocaleCodes("name:")` for the shipped codes.
    pub fn osm_name_prefixes(self) -> Vec<String> {
        let code = self.code();
        let mut prefixes = Vec::new();
        match code {
            "zh_CN" => {
                for variant in ["zh-Hans-CN", "zh-Hans", "zh"] {
                    prefixes.push(format!("name:{variant}"));
                }
            }
            "zh_TW" => {
                for variant in ["zh-Hant-TW", "zh-Hant", "zh"] {
                    prefixes.push(format!("name:{variant}"));
                }
            }
            _ => {
                prefixes.push(format!("name:{code}"));
                if let Some((base, _)) = code.split_once('_') {
                    prefixes.push(format!("name:{base}"));
                }
            }
        }
        prefixes.push("name".to_owned());
        prefixes
    }

    /// The bundled catalog, parsed once.
    pub fn catalog(self) -> &'static Catalog {
        CATALOGS[self.index].get_or_init(|| Catalog::parse(DEFINITIONS[self.index].raw))
    }

    /// The bundled tagging-preset translation table, when JOSM ships a
    /// catalog for this language.
    pub fn preset_catalog(self) -> Option<&'static Catalog> {
        let raw = DEFINITIONS[self.index].preset_raw?;
        Some(PRESET_CATALOGS[self.index].get_or_init(|| Catalog::parse(raw)))
    }

    /// Applies the display pipeline to a translated string: bidi reordering for
    /// right-to-left languages and CJK break opportunities.
    fn display<'a>(self, raw: &'a str) -> &'a str {
        if !crate::bidi::base_direction(self).is_rtl() {
            return with_cjk_breaks(raw);
        }
        let ordered = crate::bidi::visual(raw, Direction::Rtl);
        if ordered == raw {
            return with_cjk_breaks(raw);
        }
        with_cjk_breaks(display_cache(ordered))
    }

    /// [`Self::display`] for a string that is already owned.
    fn display_owned(self, text: String) -> String {
        if !crate::bidi::base_direction(self).is_rtl() {
            return crate::ui::cjk::insert_breaks(&text).into_owned();
        }
        let ordered = crate::bidi::visual(&text, Direction::Rtl);
        crate::ui::cjk::insert_breaks(&ordered).into_owned()
    }

    /// Translates `msgid`, falling back to the English source on a miss.
    ///
    /// Right-to-left catalogs are reordered by [`crate::bidi`]; Chinese,
    /// Japanese and Korean text gets invisible U+200B break opportunities
    /// from [`crate::ui::cjk`] so it wraps even though it has no spaces.
    pub fn t<'a>(self, msgid: &'a str) -> &'a str {
        // The catalog lives in a static; its values coerce to the msgid's
        // lifetime, so callers can keep holding `msgid` (usually a literal).
        self.display(self.catalog().get(msgid).unwrap_or(msgid))
    }

    /// The preset table lookup for `text`, falling back to the UI catalog and
    /// then to English. The second value says whether the result needs
    /// JOSM's `MessageFormat` step: the preset table and the English source
    /// follow JOSM's quoting conventions, the hand-kept UI catalog does not.
    /// The UI fallback keeps generic preset labels such as `<different>`
    /// translated for a language without a JOSM preset table (Hebrew), while
    /// preset-origin strings simply stay English.
    fn preset_raw<'a>(self, text: &'a str) -> (&'a str, bool) {
        if let Some(translated) = self.preset_catalog().and_then(|catalog| catalog.get(text)) {
            return (translated, true);
        }
        if let Some(translated) = self.catalog().get(text) {
            return (translated, false);
        }
        (text, true)
    }

    /// JOSM's `tr(text)` for preset content: a plain lookup, `MessageFormat`
    /// unquoting, then the display pipeline.
    pub fn preset_t<'a>(self, text: &'a str) -> &'a str {
        let (raw, format) = self.preset_raw(text);
        if !format {
            return self.display(raw);
        }
        let formatted = message_format(raw, false);
        if formatted == raw {
            self.display(raw)
        } else {
            display_cache(self.display_owned(formatted))
        }
    }

    /// JOSM's `trc(context, text)` for preset content: the catalog key is
    /// `_:<context>\n<text>` and there is no fallback to the plain key.
    pub fn preset_trc(self, context: &str, text: &str) -> String {
        let key = format!("_:{context}\n{text}");
        let raw = self
            .preset_catalog()
            .and_then(|catalog| catalog.get(&key))
            .unwrap_or(text);
        // JOSM's trc always runs MessageFormat with one null argument.
        let formatted = message_format(raw, true);
        self.display_owned(formatted)
    }

    /// JOSM's `trc` with a context and `tr` without one.
    pub fn preset_text(self, context: Option<&str>, text: &str) -> String {
        match context {
            Some(context) => self.preset_trc(context, text),
            None => self.preset_t(text).to_owned(),
        }
    }

    /// Translates `msgid` and fills its `{0}`, `{1}`, ... placeholders.
    ///
    /// The bidi ordering runs after the values are filled, so an inserted
    /// Latin name, number or path stays an LTR island inside an RTL line.
    pub fn tf(self, msgid: &str, values: &[&dyn std::fmt::Display]) -> String {
        let raw = self.catalog().get(msgid).unwrap_or(msgid);
        let filled = fill(raw, values);
        let mut text = if crate::bidi::base_direction(self).is_rtl() {
            crate::bidi::visual(&filled, Direction::Rtl)
        } else {
            filled
        };
        if let std::borrow::Cow::Owned(broken) = crate::ui::cjk::insert_breaks(&text) {
            text = broken;
        }
        text
    }

    /// The translated entry count: catalog entries whose msgid is in the
    /// English inventory and whose text is not empty. Identical-to-English
    /// entries (numbers, paths, examples) count, as in `COVERAGE.md`.
    pub fn translated(self) -> usize {
        let english = Language::english().catalog();
        self.catalog()
            .entries
            .iter()
            .filter(|(msgid, msgstr)| {
                english.entries.contains_key(*msgid) && !msgstr.trim().is_empty()
            })
            .count()
    }

    /// How much of the English msgid list this catalog carries, in percent.
    pub fn coverage(self) -> f32 {
        let total = Language::english().catalog().len();
        if total == 0 {
            100.0
        } else {
            self.translated() as f32 * 100.0 / total as f32
        }
    }

    /// `Deutsch (de, 62%)`, for the language list and diagnostics.
    pub fn label(self) -> String {
        format!("{} ({}, {:.0}%)", self.name(), self.code(), self.coverage())
    }

    /// Whether this is the English fallback catalog.
    #[cfg(test)]
    pub fn is_english(self) -> bool {
        self.index == 0
    }
}

/// Reordered or break-hinted strings are handed out as `&'static str` so
/// [`Language::t`] can keep its borrowed return type; the cache bounds the leak
/// to one entry per distinct displayed string.
static DISPLAY_CACHE: OnceLock<Mutex<HashMap<String, &'static str>>> = OnceLock::new();

fn display_cache(text: String) -> &'static str {
    let cache = DISPLAY_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let mut cache = cache.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(ordered) = cache.get(&text) {
        return ordered;
    }
    let ordered: &'static str = Box::leak(text.into_boxed_str());
    cache.insert(ordered.to_owned(), ordered);
    ordered
}

/// `text` with CJK break opportunities, cached when one had to be inserted.
fn with_cjk_breaks(text: &str) -> &str {
    match crate::ui::cjk::insert_breaks(text) {
        std::borrow::Cow::Borrowed(text) => text,
        std::borrow::Cow::Owned(broken) => display_cache(broken),
    }
}

/// The subset of Java `MessageFormat` JOSM's translation layer relies on:
/// doubled apostrophes become one literal apostrophe, a lone apostrophe
/// quotes the text that follows (so `{` loses its placeholder meaning), and a
/// `{0}` placeholder becomes `null` when the one argument is null (JOSM's
/// `trc` always passes one null argument).
///
/// Preset strings contain no `{n}` placeholders, so this only has to match
/// MessageFormat for quotes and for the `{0}` of a translated preset string.
fn message_format(text: &str, null_argument: bool) -> String {
    if !text.contains('\'') && !(null_argument && text.contains("{0}")) {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut quoted = false;
    while let Some(ch) = chars.next() {
        match ch {
            '\'' => {
                if chars.peek() == Some(&'\'') {
                    chars.next();
                    out.push('\'');
                } else {
                    quoted = !quoted;
                }
            }
            '{' if !quoted => {
                let mut inner = String::new();
                let mut closed = false;
                for next in chars.by_ref() {
                    if next == '}' {
                        closed = true;
                        break;
                    }
                    inner.push(next);
                }
                if closed && null_argument && inner == "0" {
                    out.push_str("null");
                } else {
                    out.push('{');
                    out.push_str(&inner);
                    if closed {
                        out.push('}');
                    }
                }
            }
            other => out.push(other),
        }
    }
    out
}

/// Fills `{0}`, `{1}`, ... placeholders in a translated template.
///
/// Catalogs use positional placeholders (JOSM's convention too), so a
/// translation can reorder or repeat a value. Anything that is not a closed
/// `{digits}` group - a Rust `{}`, a format spec such as `{0:.1}`, or JOSM's
/// plural `{0,choice,...}` syntax - is kept verbatim, and an out-of-range
/// placeholder stays visible instead of panicking.
pub fn fill(template: &str, values: &[&dyn std::fmt::Display]) -> String {
    let mut out = String::with_capacity(template.len());
    let mut chars = template.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '{' {
            out.push(ch);
            continue;
        }
        let mut digits = String::new();
        let mut closed = false;
        while let Some(&next) = chars.peek() {
            if next.is_ascii_digit() {
                digits.push(next);
                chars.next();
            } else if next == '}' {
                chars.next();
                closed = true;
                break;
            } else {
                break;
            }
        }
        if closed && !digits.is_empty() {
            let index: usize = digits.parse().unwrap_or(usize::MAX);
            match values.get(index) {
                Some(value) => out.push_str(&value.to_string()),
                None => {
                    out.push('{');
                    out.push_str(&digits);
                    out.push('}');
                }
            }
        } else {
            out.push('{');
            out.push_str(&digits);
            if closed {
                out.push('}');
            }
        }
    }
    out
}

/// The `{n}` placeholder indexes a template uses, in a stable order.
fn placeholder_indexes(template: &str) -> std::collections::BTreeSet<usize> {
    let mut out = std::collections::BTreeSet::new();
    let mut chars = template.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '{' {
            continue;
        }
        let mut digits = String::new();
        let mut closed = false;
        while let Some(&next) = chars.peek() {
            if next.is_ascii_digit() {
                digits.push(next);
                chars.next();
            } else if next == '}' {
                chars.next();
                closed = true;
                break;
            } else {
                break;
            }
        }
        if closed && !digits.is_empty() {
            if let Ok(index) = digits.parse() {
                out.insert(index);
            }
        }
    }
    out
}

fn normalise_code(code: &str) -> String {
    code.trim().replace('-', "_").to_ascii_lowercase()
}

/// Maps a POSIX locale such as `de_DE.UTF-8` or `pt-BR` to a shipped catalog.
fn locale_to_language(locale: &str) -> Option<Language> {
    let locale = locale.trim();
    if locale.is_empty() || locale == "C" || locale == "POSIX" {
        return None;
    }
    let code = locale
        .split(['.', '@'])
        .next()
        .unwrap_or(locale)
        .replace('-', "_");
    Language::from_code(&code).or_else(|| {
        let base = code.split('_').next()?;
        Language::from_code(base)
    })
}

fn split_unescaped_tab(line: &str) -> Option<(&str, &str)> {
    let mut escaped = false;
    for (index, ch) in line.char_indices() {
        if escaped {
            escaped = false;
        } else if ch == '\\' {
            escaped = true;
        } else if ch == '\t' {
            return Some((&line[..index], &line[index + 1..]));
        }
    }
    None
}

fn unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        match chars.next() {
            Some('t') => out.push('\t'),
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('\\') => out.push('\\'),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placeholders_are_filled_without_touching_other_braces() {
        assert_eq!(fill("Opened {0}", &[&"a.osm"]), "Opened a.osm");
        // A translation may reorder or repeat the values.
        assert_eq!(fill("{1}: {0} ({1})", &[&7, &"nodes"]), "nodes: 7 (nodes)");
        // Unknown syntax and out-of-range placeholders stay literal.
        assert_eq!(fill("{} {0:.1} {2}", &[&5]), "{} {0:.1} {2}");
        assert_eq!(fill("{0,choice,0#none|1#one}", &[&1]), "{0,choice,0#none|1#one}");
        assert_eq!(fill("no placeholders", &[]), "no placeholders");
        assert_eq!(fill("{", &[]), "{");
    }

    #[test]
    fn catalog_lookup_and_english_fallback() {
        let catalog = Catalog::parse(
            "# comment\n\
             Preferences\tEinstellungen\n\
             Show nodes\tKnoten anzeigen\n\
             A\\\\B\tC\\\\D\n\
             Tab\\there\tTab\\tdort\n\
             Preferences\tignored duplicate\n",
        );
        assert_eq!(catalog.get("Preferences"), Some("Einstellungen"));
        assert_eq!(catalog.get("Show nodes"), Some("Knoten anzeigen"));
        assert_eq!(catalog.get("A\\B"), Some("C\\D"));
        assert_eq!(catalog.get("Tab\there"), Some("Tab\tdort"));
        assert_eq!(catalog.get("Preferences"), Some("Einstellungen"));
        assert_eq!(catalog.get("Unknown string"), None);
        assert_eq!(catalog.translate("Unknown string"), "Unknown string");
        assert_eq!(catalog.translate("Preferences"), "Einstellungen");
    }

    #[test]
    fn a_hash_prefixed_msgid_is_data_when_it_has_a_tab() {
        // Help pages start with a Markdown heading, so their msgid starts
        // with `#`; only a line without the msgid/msgstr tab is a comment.
        let catalog = Catalog::parse("# a comment\n# Heading\t# Heading\n");
        assert_eq!(catalog.len(), 1);
        assert_eq!(catalog.get("# Heading"), Some("# Heading"));
        assert_eq!(catalog.get("# a comment"), None);
    }

    #[test]
    fn malformed_lines_are_skipped() {
        let catalog = Catalog::parse("no tab here\n\n\torphan\nKey\tValue\n");
        assert_eq!(catalog.len(), 1);
        assert_eq!(catalog.translate("Key"), "Value");
        assert_eq!(catalog.translate("no tab here"), "no tab here");
    }

    #[test]
    fn every_shipped_catalog_has_known_msgids() {
        let english = Language::english().catalog();
        for language in Language::all() {
            for msgid in language.catalog().msgids() {
                assert!(
                    english.get(msgid).is_some(),
                    "{} translates a msgid missing from en.lang: {msgid:?}",
                    language.code()
                );
            }
            for (msgid, msgstr) in &language.catalog().entries {
                assert!(
                    !msgstr.trim().is_empty(),
                    "{} has an empty translation for {msgid:?}",
                    language.code()
                );
            }
        }
    }

    #[test]
    fn every_translation_keeps_the_english_placeholders_and_is_not_empty() {
        let english = Language::english().catalog();
        for language in Language::all().skip(1) {
            for (msgid, msgstr) in &language.catalog().entries {
                let source = english.get(msgid).unwrap_or(msgid);
                assert!(
                    !msgstr.trim().is_empty(),
                    "{} has an empty translation for {msgid:?}",
                    language.code()
                );
                assert_eq!(
                    placeholder_indexes(msgstr),
                    placeholder_indexes(source),
                    "{} translates {msgid:?} with different {{n}} placeholders: {msgstr:?}",
                    language.code()
                );
            }
        }
    }

    #[test]
    fn coverage_report_matches_the_shipped_catalogs() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("lang/COVERAGE.md");
        let report = std::fs::read_to_string(&path)
            .unwrap_or_else(|error| panic!("cannot read {}: {error}", path.display()));
        let total = Language::english().catalog().len();
        for language in Language::all() {
            let code = format!("`{}`", language.code());
            let row = report
                .lines()
                .filter(|line| line.starts_with("| "))
                .find(|line| {
                    let cells: Vec<&str> = line.split('|').map(str::trim).collect();
                    cells.len() == 8 && cells[2] == code
                })
                .unwrap_or_else(|| panic!("COVERAGE.md has no row for {}", language.code()));
            let cells: Vec<&str> = row.split('|').map(str::trim).collect();
            assert_eq!(
                cells[3],
                total.to_string(),
                "{}: msgid total in COVERAGE.md",
                language.code()
            );
            assert_eq!(
                cells[4],
                language.translated().to_string(),
                "{}: translated count in COVERAGE.md",
                language.code()
            );
            assert_eq!(
                cells[5],
                format!("{:.0}%", language.coverage()),
                "{}: coverage in COVERAGE.md",
                language.code()
            );
        }
    }

    #[test]
    fn english_catalog_is_the_identity_list() {
        let english = Language::english();
        for (msgid, msgstr) in &english.catalog().entries {
            assert_eq!(msgid, msgstr, "en.lang must keep msgid == msgstr");
        }
        assert_eq!(english.coverage(), 100.0);
    }

    #[test]
    fn language_codes_and_coverage() {
        assert_eq!(Language::from_code("de"), Language::from_code("DE"));
        assert_eq!(Language::from_code("pt-BR"), Language::from_code("pt_BR"));
        assert_eq!(
            Language::from_code("pt_BR").map(Language::code),
            Some("pt_BR")
        );
        assert_eq!(Language::from_code("xx"), None);
        assert_eq!(Language::default(), Language::english());
        assert!(Language::english().is_english());
        assert!(!Language::from_code("de").unwrap().is_english());
        let de = Language::from_code("de").unwrap();
        assert!((0.0..=100.0).contains(&de.coverage()));
        assert!(de.label().contains("Deutsch (de"));
    }

    #[test]
    fn language_direction_follows_the_script_and_the_override() {
        assert_eq!(Language::english().direction(), Direction::Ltr);
        assert_eq!(Language::from_code("de").unwrap().direction(), Direction::Ltr);
        assert_eq!(Language::from_code("ru").unwrap().direction(), Direction::Ltr);
        let he = Language::from_code("he").unwrap();
        let ar = Language::from_code("ar").unwrap();
        assert_eq!(he.direction(), Direction::Rtl);
        assert_eq!(ar.direction(), Direction::Rtl);
        assert!(he.is_rtl() && ar.is_rtl());
        assert!(!Language::english().is_rtl());

        assert_eq!(DirectionPreference::from_setting("auto"), DirectionPreference::Auto);
        assert_eq!(DirectionPreference::from_setting("LTR"), DirectionPreference::Ltr);
        assert_eq!(DirectionPreference::from_setting("rtl"), DirectionPreference::Rtl);
        assert_eq!(DirectionPreference::from_setting("nonsense"), DirectionPreference::Auto);
        assert_eq!(DirectionPreference::Auto.resolve(he), Direction::Rtl);
        assert_eq!(DirectionPreference::Auto.resolve(Language::english()), Direction::Ltr);
        assert_eq!(DirectionPreference::Ltr.resolve(he), Direction::Ltr);
        assert_eq!(
            DirectionPreference::Rtl.resolve(Language::english()),
            Direction::Rtl
        );
        assert_eq!(DirectionPreference::Rtl.as_setting(), "rtl");
    }

    #[test]
    fn system_locales_map_when_a_catalog_exists() {
        assert_eq!(locale_to_language("de_DE.UTF-8"), Language::from_code("de"));
        assert_eq!(
            locale_to_language("pt_BR.UTF-8"),
            Language::from_code("pt_BR")
        );
        assert_eq!(locale_to_language("pt-BR"), Language::from_code("pt_BR"));
        assert_eq!(locale_to_language("fr_FR@euro"), Language::from_code("fr"));
        assert_eq!(
            locale_to_language("ru_RU.UTF-8"),
            Language::from_code("ru")
        );
        assert_eq!(locale_to_language("en_GB.UTF-8"), Some(Language::english()));
        assert_eq!(locale_to_language("C"), None);
        assert_eq!(locale_to_language("POSIX"), None);
        assert_eq!(locale_to_language(""), None);
        assert_eq!(
            locale_to_language("ja_JP.UTF-8"),
            Language::from_code("ja")
        );
        assert_eq!(
            locale_to_language("zh_CN.UTF-8"),
            Language::from_code("zh_CN")
        );
        assert_eq!(locale_to_language("zh-Hant"), None);
        assert_eq!(Language::from_setting("de").code(), "de");
        assert_eq!(Language::from_setting("nonsense").code(), "en");
    }

    #[test]
    fn osm_name_prefixes_follow_josms_language_codes() {
        let codes = |code: &str| Language::from_code(code).unwrap().osm_name_prefixes();
        assert_eq!(codes("de"), vec!["name:de", "name"]);
        assert_eq!(codes("pt_BR"), vec!["name:pt_BR", "name:pt", "name"]);
        assert_eq!(
            codes("zh_CN"),
            vec!["name:zh-Hans-CN", "name:zh-Hans", "name:zh", "name"]
        );
        assert_eq!(
            codes("zh_TW"),
            vec!["name:zh-Hant-TW", "name:zh-Hant", "name:zh", "name"]
        );
    }

    #[test]
    fn cjk_catalogs_get_break_opportunities() {
        for code in ["zh_CN", "zh_TW", "ja"] {
            let language = Language::from_code(code).unwrap();
            let raw = language.catalog().get("Preferences").unwrap();
            let shown = language.t("Preferences");
            assert_eq!(shown.replace('\u{200B}', ""), raw, "{code}");
            if crate::ui::cjk::contains_cjk(raw) {
                assert!(shown.contains('\u{200B}'), "{code}: {shown:?}");
            }
        }
        // English and the Latin catalogs are untouched.
        assert_eq!(Language::english().t("Preferences"), "Preferences");
        assert_eq!(Language::from_code("de").unwrap().t("Preferences"), "Einstellungen");
    }

    #[test]
    fn every_tr_literal_is_in_the_english_catalog() {
        // Diagnostics, examples, units and symbols are deliberately not
        // translated; the last entry is a test fixture, not a UI string.
        const SKIPPED: &[&str] = &[
            "",
            "ROSM",
            "Lat",
            "Lon",
            "m",
            "3.0",
            "52.9003523",
            "8.4055171",
            "/path/to/file.osm",
            "/path/to/file.osm or /path/to/file.osm.pbf",
            "highway=residential type:way",
            "×",
            "→",
            "⤵",
            "↑",
            "↓",
            "⤒",
            "⤓",
            "•",
            "#",
            "A string no catalog carries",
        ];
        // Every way a literal reaches the catalog: a `tr` handle, the shell,
        // or the language field directly.
        const PATTERNS: &[&str] = &[
            "tr.t(",
            "tr.tf(",
            "shell.t(",
            "shell.tf(",
            "language.t(",
        ];
        fn collect(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
            let Ok(entries) = std::fs::read_dir(dir) else {
                return;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    collect(&path, out);
                } else if path.extension().is_some_and(|ext| ext == "rs") {
                    out.push(path);
                }
            }
        }
        fn unescape_source(text: &str) -> String {
            let mut out = String::new();
            let mut chars = text.chars().peekable();
            while let Some(ch) = chars.next() {
                if ch != '\\' {
                    out.push(ch);
                    continue;
                }
                match chars.next() {
                    Some('n') => out.push('\n'),
                    Some('t') => out.push('\t'),
                    Some('r') => out.push('\r'),
                    Some('"') => out.push('"'),
                    Some('\\') => out.push('\\'),
                    // A line continuation joins the next line without its indent.
                    Some('\n') => {
                        while chars.peek().is_some_and(|ch| ch.is_whitespace()) {
                            chars.next();
                        }
                    }
                    Some(other) => {
                        out.push('\\');
                        out.push(other);
                    }
                    None => out.push('\\'),
                }
            }
            out
        }
        /// The first argument of the call whose `(` is at `open`, up to the
        /// matching `)` or the next top-level comma.
        fn first_argument(source: &str, open: usize) -> &str {
            let mut depth = 0usize;
            let mut in_string = false;
            let mut escaped = false;
            for (offset, ch) in source[open..].char_indices() {
                if in_string {
                    if escaped {
                        escaped = false;
                    } else if ch == '\\' {
                        escaped = true;
                    } else if ch == '"' {
                        in_string = false;
                    }
                    continue;
                }
                match ch {
                    '"' => in_string = true,
                    '(' => depth += 1,
                    ')' => {
                        depth -= 1;
                        if depth == 0 {
                            return &source[open + 1..open + offset];
                        }
                    }
                    ',' if depth == 1 => return &source[open + 1..open + offset],
                    _ => {}
                }
            }
            &source[open + 1..]
        }
        /// Every Rust string literal in `text`, unescaped.
        fn string_literals(text: &str) -> Vec<String> {
            let mut out = Vec::new();
            let mut chars = text.chars();
            while let Some(ch) = chars.next() {
                if ch != '"' {
                    continue;
                }
                let mut literal = String::new();
                while let Some(ch) = chars.next() {
                    if ch == '"' {
                        break;
                    }
                    if ch == '\\' {
                        literal.push(ch);
                        if let Some(next) = chars.next() {
                            literal.push(next);
                        }
                    } else {
                        literal.push(ch);
                    }
                }
                out.push(unescape_source(&literal));
            }
            out
        }
        let mut files = Vec::new();
        collect(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
            &mut files,
        );
        let english = Language::english().catalog();
        println!("English catalog inventory: {} msgids", english.len());
        for path in files {
            let source = std::fs::read_to_string(&path).unwrap();
            for pattern in PATTERNS {
                let mut from = 0;
                while let Some(offset) = source[from..].find(pattern) {
                    // The pattern ends with `(`, the call's opening paren.
                    let open = from + offset + pattern.len() - 1;
                    // Skip the scanner's own pattern table and similar text
                    // inside a string literal.
                    if matches!(source[..from + offset].chars().next_back(), Some('"') | Some('\\')) {
                        from = open + 1;
                        continue;
                    }
                    for msgid in string_literals(first_argument(&source, open)) {
                        if !SKIPPED.contains(&msgid.as_str()) {
                            assert!(
                                english.get(&msgid).is_some(),
                                "{}: {:?} is missing from lang/en.lang",
                                path.display(),
                                msgid
                            );
                        }
                    }
                    from = open + 1;
                }
            }
        }
    }

    #[test]
    fn a_partial_catalog_keeps_the_english_source() {
        let de = Language::from_code("de").unwrap();
        // Whatever German ships, a miss is the English msgid itself.
        assert_eq!(
            de.t("A string no catalog could contain 12345"),
            "A string no catalog could contain 12345"
        );
        assert_eq!(Language::english().t("Preferences"), "Preferences");
    }

    #[test]
    fn message_format_matches_java_quoting() {
        // A doubled apostrophe is one literal apostrophe.
        assert_eq!(message_format("Doctor''s Office", false), "Doctor's Office");
        assert_eq!(message_format("Doctor''s Office", true), "Doctor's Office");
        // A lone apostrophe quotes what follows, dropping the quotes.
        assert_eq!(message_format("50% 'til", false), "50% til");
        assert_eq!(message_format("a 'quoted {0} bit' b", true), "a quoted {0} bit b");
        // {0} becomes null only when one null argument is passed (trc).
        assert_eq!(message_format("x {0}", false), "x {0}");
        assert_eq!(message_format("x {0}", true), "x null");
        assert_eq!(message_format("x {1}", true), "x {1}");
        // Fast paths.
        assert_eq!(message_format("plain", true), "plain");
    }

    #[test]
    fn preset_lookups_use_context_keys_and_never_the_plain_key() {
        let de = Language::from_code("de").unwrap();
        assert_eq!(de.preset_trc("Highway", "Residential"), "Ortsstraße");
        // The plain key has a different translation (or none): a contextual
        // miss returns English, like JOSM's trc.
        assert_eq!(de.preset_trc("no such context", "Residential"), "Residential");
        assert_eq!(de.preset_trc("Highway", "no such preset name"), "no such preset name");
        assert_eq!(de.preset_trc("car", "Parking"), "Parken");
    }

    #[test]
    fn preset_plain_lookups_fall_back_to_the_ui_catalog_and_english() {
        let de = Language::from_code("de").unwrap();
        // A preset-table entry.
        assert_eq!(de.preset_t("Optional Attributes:"), "Optionale Merkmale:");
        // <different> is also a generic UI string; the preset table carries it.
        assert_eq!(de.preset_t("<different>"), "<unterschiedlich>");
        // An unknown string stays English.
        assert_eq!(de.preset_t("a string no preset catalog has"), "a string no preset catalog has");
        // JOSM's quoting is undone for the English source too.
        assert_eq!(Language::english().preset_t("Doctor''s Office"), "Doctor's Office");
    }

    #[test]
    fn preset_content_for_hebrew_falls_back_to_english_but_keeps_ui_strings() {
        let he = Language::from_code("he").unwrap();
        assert!(he.preset_catalog().is_none());
        // Preset-origin strings have no Hebrew JOSM table: English.
        assert_eq!(he.preset_trc("Highway", "Residential"), "Residential");
        // Generic preset UI labels still come from the 100% UI catalog.
        assert_ne!(he.preset_t("<different>"), "<different>");
    }

    #[test]
    fn every_shipped_preset_catalog_parses_and_translates_something() {
        for language in Language::all() {
            let Some(catalog) = language.preset_catalog() else {
                assert!(
                    matches!(language.code(), "en" | "he"),
                    "{} has no JOSM preset source",
                    language.code()
                );
                continue;
            };
            assert!(catalog.len() > 100, "{}: {}", language.code(), catalog.len());
            for (msgid, msgstr) in &catalog.entries {
                assert!(!msgid.is_empty());
                assert!(
                    !msgstr.trim().is_empty(),
                    "{} has an empty preset translation for {msgid:?}",
                    language.code()
                );
            }
        }
    }

    #[test]
    fn the_preset_coverage_report_lists_every_generated_language() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("lang/presets/COVERAGE.md");
        let report = std::fs::read_to_string(&path)
            .unwrap_or_else(|error| panic!("cannot read {}: {error}", path.display()));
        for language in Language::all() {
            let code = format!("`{}`", language.code());
            let row = report.lines().find(|line| {
                let cells: Vec<&str> = line.split('|').map(str::trim).collect();
                cells.len() == 10 && cells[2] == code
            });
            match language.code() {
                "he" => {
                    assert!(row.is_none(), "Hebrew must not claim a JOSM source");
                    assert!(report.contains("`he`: no JOSM"));
                }
                "en" => {
                    let row = row.expect("COVERAGE.md has the English source row");
                    let cells: Vec<&str> = row.split('|').map(str::trim).collect();
                    assert_eq!(cells[3], "`en.lang`");
                }
                _ => {
                    let row = row.unwrap_or_else(|| {
                        panic!("COVERAGE.md has no row for {}", language.code())
                    });
                    let cells: Vec<&str> = row.split('|').map(str::trim).collect();
                    assert_eq!(
                        cells[3],
                        format!("`{}.lang`", language.code()),
                        "{}: JOSM source column",
                        language.code()
                    );
                }
            }
        }
    }
}
