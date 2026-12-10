//! The shell's string catalog and language selection.
//!
//! Every user-facing string is written in English in the source and looked up
//! with [`Language::t`]. A catalog only has to carry the strings a language
//! actually translates: a miss falls back to the English msgid, so a partial
//! catalog is always safe to ship.
//!
//! Catalogs live in `lang/<code>.lang`, one `msgid<TAB>msgstr` line per entry
//! (see [`Catalog::parse`]). `lang/en.lang` is the canonical list of msgids;
//! the other files are generated from JOSM's `.lang` files by
//! `tools/josm-translations` and may be edited by hand afterwards.
//!
//! The catalogs are compiled into the binary with `include_str!` and parsed on
//! first use into a static [`OnceLock`]. A [`Language`] is therefore a copyable
//! handle with no borrow of the UI state: it can be captured by a widget
//! closure while the rest of the app is mutably borrowed.

use std::collections::HashMap;
use std::sync::OnceLock;

/// One shipped catalog.
struct Definition {
    /// The stable config code, e.g. `de` or `pt_BR`.
    code: &'static str,
    /// The name shown in the language list, in that language.
    name: &'static str,
    /// The bundled catalog source.
    raw: &'static str,
}

/// Every language whose catalog is compiled in. English comes first and is the
/// fallback for every miss.
static DEFINITIONS: &[Definition] = &[
    Definition {
        code: "en",
        name: "English",
        raw: include_str!("../lang/en.lang"),
    },
    Definition {
        code: "de",
        name: "Deutsch",
        raw: include_str!("../lang/de.lang"),
    },
    Definition {
        code: "fr",
        name: "Français",
        raw: include_str!("../lang/fr.lang"),
    },
    Definition {
        code: "es",
        name: "Español",
        raw: include_str!("../lang/es.lang"),
    },
    Definition {
        code: "nl",
        name: "Nederlands",
        raw: include_str!("../lang/nl.lang"),
    },
    Definition {
        code: "it",
        name: "Italiano",
        raw: include_str!("../lang/it.lang"),
    },
    Definition {
        code: "pt_BR",
        name: "Português (Brasil)",
        raw: include_str!("../lang/pt_BR.lang"),
    },
];

/// The setting that means "follow the desktop locale if a catalog matches".
pub const SYSTEM_SETTING: &str = "system";

static CATALOGS: [OnceLock<Catalog>; DEFINITIONS.len()] =
    [const { OnceLock::new() }; DEFINITIONS.len()];

/// A parsed `msgid -> msgstr` table.
#[derive(Debug, Default)]
pub struct Catalog {
    entries: HashMap<String, String>,
}

impl Catalog {
    /// Parses the line-based catalog format.
    ///
    /// Blank lines and lines starting with `#` are comments. Every other line
    /// is `msgid<TAB>msgstr`; `\\`, `\t`, `\n` and `\r` are the only escapes.
    /// A duplicate msgid keeps its first translation, so a hand edit lower in
    /// the file cannot silently override the generated block.
    pub fn parse(raw: &str) -> Self {
        let mut entries = HashMap::new();
        for line in raw.lines() {
            let line = line.strip_suffix('\r').unwrap_or(line);
            if line.is_empty() || line.starts_with('#') {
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

    /// The bundled catalog, parsed once.
    pub fn catalog(self) -> &'static Catalog {
        CATALOGS[self.index].get_or_init(|| Catalog::parse(DEFINITIONS[self.index].raw))
    }

    /// Translates `msgid`, falling back to the English source on a miss.
    pub fn t<'a>(self, msgid: &'a str) -> &'a str {
        // The catalog lives in a static; its values coerce to the msgid's
        // lifetime, so callers can keep holding `msgid` (usually a literal).
        self.catalog().get(msgid).unwrap_or(msgid)
    }

    /// The translated entry count.
    pub fn translated(self) -> usize {
        self.catalog().len()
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
    fn system_locales_map_when_a_catalog_exists() {
        assert_eq!(locale_to_language("de_DE.UTF-8"), Language::from_code("de"));
        assert_eq!(
            locale_to_language("pt_BR.UTF-8"),
            Language::from_code("pt_BR")
        );
        assert_eq!(locale_to_language("pt-BR"), Language::from_code("pt_BR"));
        assert_eq!(locale_to_language("fr_FR@euro"), Language::from_code("fr"));
        assert_eq!(locale_to_language("en_GB.UTF-8"), Some(Language::english()));
        assert_eq!(locale_to_language("C"), None);
        assert_eq!(locale_to_language("POSIX"), None);
        assert_eq!(locale_to_language(""), None);
        assert_eq!(locale_to_language("ja_JP.UTF-8"), None);
        assert_eq!(Language::from_setting("de").code(), "de");
        assert_eq!(Language::from_setting("nonsense").code(), "en");
    }

    #[test]
    fn every_tr_literal_is_in_the_english_catalog() {
        // Diagnostics, examples and units are deliberately not translated.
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
        let mut files = Vec::new();
        collect(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
            &mut files,
        );
        let english = Language::english().catalog();
        for path in files {
            let source = std::fs::read_to_string(&path).unwrap();
            let mut rest = source.as_str();
            while let Some(start) = rest.find("tr.t(\"") {
                rest = &rest[start + 6..];
                let mut end = 0;
                let mut escaped = false;
                for (index, ch) in rest.char_indices() {
                    if escaped {
                        escaped = false;
                    } else if ch == '\\' {
                        escaped = true;
                    } else if ch == '"' {
                        end = index;
                        break;
                    }
                }
                let msgid = unescape(&rest[..end]);
                if !SKIPPED.contains(&msgid.as_str()) {
                    assert!(
                        english.get(&msgid).is_some(),
                        "{}: {:?} is missing from lang/en.lang",
                        path.display(),
                        msgid
                    );
                }
                rest = &rest[end..];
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
}
