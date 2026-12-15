//! Keeps ROSM's language catalogs and their coverage report in sync.
//!
//! ROSM catalogs are plain `msgid<TAB>msgstr` lines (see `src/i18n.rs`).
//! `lang/en.lang` is the canonical msgid inventory; every other catalog only
//! carries the strings it translates, and a miss falls back to English.
//!
//! Subcommands:
//!
//! - `report` reads `en.lang` and every shipped catalog and prints, per
//!   language, the msgid total, the translated count, the coverage and the
//!   missing and stale keys. With `--report FILE` it writes the Markdown table
//!   (COVERAGE.md); with `--emit-missing CODE` it prints the missing msgids of
//!   one language, escaped the way a catalog stores them.
//! - `import` reads JOSM's paired binary `.lang` files (Big-endian `u16` byte
//!   length followed by UTF-8 bytes; `0` missing, `0xFFFE` identical to
//!   English, `0xFFFF` ends the single-string block) and adds the exact msgid
//!   matches that are still missing from a catalog. Hand translations are
//!   never overwritten unless `--regenerate` asks for a fresh catalog.
//! - `merge` folds a hand-written catalog fragment into a shipped catalog,
//!   which is how a batch of manual translations is applied.
//!
//! Usage, from `rust/gui`:
//!
//! ```sh
//! cargo run --manifest-path tools/josm-translations/Cargo.toml -- report \
//!     --langs de,fr,es,nl,it,pt_BR --josm ../../../josm/resources/data \
//!     --report lang/COVERAGE.md
//! cargo run --manifest-path tools/josm-translations/Cargo.toml -- import \
//!     --josm ../../../josm/resources/data --langs de,fr,es,nl,it,pt_BR \
//!     --overrides tools/josm-translations/overrides
//! cargo run --manifest-path tools/josm-translations/Cargo.toml -- merge \
//!     --code de --from /tmp/de-batch-1.lang
//! ```

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

fn main() {
    if let Err(error) = run(std::env::args().skip(1)) {
        eprintln!("josm-translations: {error}");
        std::process::exit(1);
    }
}

fn run(args: impl Iterator<Item = String>) -> Result<(), String> {
    let mut args = args;
    let command = args
        .next()
        .ok_or("expected a command: report, import or merge (--help)")?;
    match command.as_str() {
        "report" => report(ReportOptions::parse(args)?),
        "import" => import(ImportOptions::parse(args)?),
        "merge" => merge(MergeOptions::parse(args)?),
        "-h" | "--help" | "help" => {
            println!(
                "usage: josm-translations <command> [options]\n\
                 \n\
                 commands:\n\
                   report  [--en FILE] [--langs-dir DIR] --langs de,fr,...\n\
                           [--josm DIR] [--report FILE] [--emit-missing CODE]\n\
                   import  --josm DIR [--en FILE] [--langs-dir DIR] --langs de,...\n\
                           [--overrides DIR] [--regenerate]\n\
                   merge   [--en FILE] [--langs-dir DIR] --code de --from FILE"
            );
            Ok(())
        }
        other => Err(format!("unknown command {other:?}; try --help")),
    }
}

/// Options shared by the three commands.
struct Common {
    en: PathBuf,
    langs_dir: PathBuf,
}

impl Common {
    fn default() -> Self {
        Self {
            en: PathBuf::from("lang/en.lang"),
            langs_dir: PathBuf::from("lang"),
        }
    }

    /// The canonical English catalog.
    fn english(&self) -> Result<BTreeMap<String, String>, String> {
        let text = std::fs::read_to_string(&self.en)
            .map_err(|error| format!("cannot read {}: {error}", self.en.display()))?;
        let catalog = parse_catalog(&text);
        if catalog.is_empty() {
            return Err(format!("{} has no msgids", self.en.display()));
        }
        Ok(catalog)
    }

    fn catalog_path(&self, code: &str) -> PathBuf {
        self.langs_dir.join(format!("{code}.lang"))
    }

    fn read_catalog(&self, code: &str) -> Result<BTreeMap<String, String>, String> {
        let path = self.catalog_path(code);
        let text = std::fs::read_to_string(&path)
            .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
        Ok(parse_catalog(&text))
    }
}

struct ReportOptions {
    common: Common,
    langs: Vec<String>,
    josm: Option<PathBuf>,
    report: Option<PathBuf>,
    emit_missing: Option<String>,
}

impl ReportOptions {
    fn parse(mut args: impl Iterator<Item = String>) -> Result<Self, String> {
        let mut common = Common::default();
        let mut langs = Vec::new();
        let mut josm = None;
        let mut report = None;
        let mut emit_missing = None;
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--en" => common.en = PathBuf::from(args.next().ok_or("--en needs a file")?),
                "--langs-dir" => {
                    common.langs_dir =
                        PathBuf::from(args.next().ok_or("--langs-dir needs a directory")?)
                }
                "--langs" => langs = parse_langs(&mut args)?,
                "--josm" => {
                    josm = Some(PathBuf::from(
                        args.next().ok_or("--josm needs a directory")?,
                    ))
                }
                "--report" => {
                    report = Some(PathBuf::from(args.next().ok_or("--report needs a file")?))
                }
                "--emit-missing" => {
                    emit_missing = Some(args.next().ok_or("--emit-missing needs a language code")?)
                }
                other => return Err(format!("unknown argument {other:?}; try --help")),
            }
        }
        if langs.is_empty() {
            return Err("--langs is required (for example de,fr,es,nl,it,pt_BR)".to_owned());
        }
        Ok(Self {
            common,
            langs,
            josm,
            report,
            emit_missing,
        })
    }
}

/// One catalog's coverage against the English inventory.
#[derive(Debug, Default)]
struct Stats {
    total: usize,
    translated: usize,
    /// English msgids the catalog does not carry, in English order.
    missing: Vec<String>,
    /// Catalog msgids that are not in `en.lang`, in catalog order.
    stale: Vec<String>,
    /// Translated entries whose text is identical to English.
    identical: Vec<String>,
    /// Translated entries whose placeholder set differs from English.
    bad_placeholders: Vec<String>,
}

impl Stats {
    fn coverage(&self) -> f32 {
        if self.total == 0 {
            100.0
        } else {
            self.translated as f32 * 100.0 / self.total as f32
        }
    }

    fn percent(&self) -> String {
        format!("{:.0}%", self.coverage())
    }
}

fn stats(english: &BTreeMap<String, String>, catalog: &BTreeMap<String, String>) -> Stats {
    let mut stats = Stats {
        total: english.len(),
        ..Stats::default()
    };
    for (msgid, msgstr) in catalog {
        match english.get(msgid) {
            None => stats.stale.push(msgid.clone()),
            Some(source) => {
                if msgstr.trim().is_empty() {
                    continue;
                }
                stats.translated += 1;
                if msgstr == source {
                    stats.identical.push(msgid.clone());
                }
                if placeholders(msgstr) != placeholders(source) {
                    stats.bad_placeholders.push(msgid.clone());
                }
            }
        }
    }
    stats.missing = english
        .keys()
        .filter(|msgid| !catalog.contains_key(*msgid))
        .cloned()
        .collect();
    stats
}

/// The set of `{n}` placeholders in a template.
fn placeholders(template: &str) -> std::collections::BTreeSet<u32> {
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

fn report(options: ReportOptions) -> Result<(), String> {
    let english = options.common.english()?;
    let mut rows = Vec::new();
    let mut failures = Vec::new();
    for code in &options.langs {
        let catalog = options.common.read_catalog(code)?;
        let stats = stats(&english, &catalog);
        // Keep stdout clean for --emit-missing: the summary goes to stderr
        // when the missing list is the actual output.
        let summary = format!(
            "{code}: {} of {} msgids ({}), {} missing, {} stale, {} identical, {} bad placeholders",
            stats.translated,
            stats.total,
            stats.percent(),
            stats.missing.len(),
            stats.stale.len(),
            stats.identical.len(),
            stats.bad_placeholders.len()
        );
        if options.emit_missing.is_some() {
            eprintln!("{summary}");
        } else {
            println!("{summary}");
        }
        for msgid in &stats.stale {
            failures.push(format!("{code}: stale msgid {msgid:?}"));
        }
        for msgid in &stats.bad_placeholders {
            failures.push(format!("{code}: placeholders differ for {msgid:?}"));
        }
        rows.push((code.clone(), stats));
    }
    if let Some(code) = &options.emit_missing {
        let row = rows
            .iter()
            .find(|(candidate, _)| candidate == code)
            .ok_or_else(|| format!("--emit-missing {code:?} is not in --langs"))?;
        for msgid in &row.1.missing {
            println!("{}", escape(msgid));
        }
    }
    if let Some(path) = &options.report {
        let text = render_report(&rows, &english, options.josm.as_deref());
        std::fs::write(path, text)
            .map_err(|error| format!("cannot write {}: {error}", path.display()))?;
        println!("wrote {}", path.display());
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(failures.join("\n"))
    }
}

fn render_report(
    rows: &[(String, Stats)],
    english: &BTreeMap<String, String>,
    josm: Option<&Path>,
) -> String {
    let mut out = String::new();
    out.push_str("# ROSM language catalog coverage\n\n");
    out.push_str(
        "Generated by `tools/josm-translations report` from `lang/en.lang` and \
         the shipped catalogs. Coverage is the share of English msgids with a \
         non-empty translation; every other string falls back to English. An \
         entry identical to English (a number, a path, an example) counts as \
         translated. `JOSM catalog` is the JOSM translation file a language is \
         imported from.\n\n",
    );
    out.push_str("| Language | Code | Msgids | Translated | Coverage | JOSM catalog |\n");
    out.push_str("| --- | --- | ---: | ---: | ---: | --- |\n");
    let _ = writeln!(
        out,
        "| English (source) | `en` | {} | {} | 100% | - |",
        english.len(),
        english.len()
    );
    for (code, stats) in rows {
        let josm = josm
            .map(|_| format!("`{code}.lang`"))
            .unwrap_or_else(|| "-".to_owned());
        let _ = writeln!(
            out,
            "| {} | `{code}` | {} | {} | {} | {josm} |",
            language_name(code),
            stats.total,
            stats.translated,
            stats.percent()
        );
    }
    // The fallback list: every msgid a catalog does not translate stays
    // English, so the report lists them per language.
    for (code, stats) in rows {
        if stats.missing.is_empty() {
            continue;
        }
        let _ = writeln!(out, "\n## Missing `{code}` msgids\n");
        let _ = writeln!(
            out,
            "{} msgid(s) fall back to English:\n",
            stats.missing.len()
        );
        out.push_str("```\n");
        for msgid in &stats.missing {
            let _ = writeln!(out, "{}", escape(msgid));
        }
        out.push_str("```\n");
    }
    out
}

struct ImportOptions {
    common: Common,
    josm: PathBuf,
    langs: Vec<String>,
    overrides: Option<PathBuf>,
    regenerate: bool,
}

impl ImportOptions {
    fn parse(mut args: impl Iterator<Item = String>) -> Result<Self, String> {
        let mut common = Common::default();
        let mut josm = None;
        let mut langs = Vec::new();
        let mut overrides = None;
        let mut regenerate = false;
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--en" => common.en = PathBuf::from(args.next().ok_or("--en needs a file")?),
                "--langs-dir" => {
                    common.langs_dir =
                        PathBuf::from(args.next().ok_or("--langs-dir needs a directory")?)
                }
                "--josm" => {
                    josm = Some(PathBuf::from(
                        args.next().ok_or("--josm needs a directory")?,
                    ))
                }
                "--langs" => langs = parse_langs(&mut args)?,
                "--overrides" => {
                    overrides = Some(PathBuf::from(
                        args.next().ok_or("--overrides needs a directory")?,
                    ))
                }
                "--regenerate" => regenerate = true,
                other => return Err(format!("unknown argument {other:?}; try --help")),
            }
        }
        if langs.is_empty() {
            return Err("--langs is required (for example de,fr,es,nl,it,pt_BR)".to_owned());
        }
        Ok(Self {
            common,
            josm: josm.ok_or("--josm is required")?,
            langs,
            overrides,
            regenerate,
        })
    }
}

fn import(options: ImportOptions) -> Result<(), String> {
    let english = options.common.english()?;
    let josm_en_path = options.josm.join("en.lang");
    let josm_en = std::fs::read(&josm_en_path)
        .map_err(|error| format!("cannot read {}: {error}", josm_en_path.display()))?;
    let josm_en = parse_josm_singles(&josm_en)
        .map_err(|error| format!("{}: {error}", josm_en_path.display()))?;
    for code in &options.langs {
        let path = options.josm.join(format!("{code}.lang"));
        let bytes = std::fs::read(&path)
            .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
        let translations =
            parse_josm_singles(&bytes).map_err(|error| format!("{}: {error}", path.display()))?;
        if translations.len() != josm_en.len() {
            return Err(format!(
                "{} has {} single strings, en.lang has {}; the files do not pair",
                path.display(),
                translations.len(),
                josm_en.len()
            ));
        }
        let mut catalog = if options.regenerate {
            BTreeMap::new()
        } else {
            options.common.read_catalog(code)?
        };
        let before = catalog.len();
        for (msgid, translated) in josm_en.iter().zip(&translations) {
            let (Some(msgid), Some(translated)) = (msgid.as_deref(), translated.as_deref()) else {
                continue;
            };
            if translated.trim().is_empty() || translated == msgid {
                continue;
            }
            if english.contains_key(msgid) {
                catalog
                    .entry(msgid.to_owned())
                    .or_insert_with(|| translated.to_owned());
            }
        }
        if let Some(dir) = &options.overrides {
            let path = dir.join(format!("{code}.lang"));
            if path.exists() {
                let text = std::fs::read_to_string(&path)
                    .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
                for (msgid, msgstr) in parse_catalog(&text) {
                    if english.contains_key(&msgid) && !msgstr.trim().is_empty() {
                        catalog.insert(msgid, msgstr);
                    }
                }
            }
        }
        let added = catalog.len().saturating_sub(before);
        let stats = stats(&english, &catalog);
        let out = options.common.catalog_path(code);
        std::fs::write(&out, render_catalog(code, &catalog, &stats))
            .map_err(|error| format!("cannot write {}: {error}", out.display()))?;
        println!(
            "{code}: {} of {} msgids ({}), {added} added from JOSM -> {}",
            stats.translated,
            stats.total,
            stats.percent(),
            out.display()
        );
    }
    Ok(())
}

struct MergeOptions {
    common: Common,
    code: String,
    from: PathBuf,
}

impl MergeOptions {
    fn parse(mut args: impl Iterator<Item = String>) -> Result<Self, String> {
        let mut common = Common::default();
        let mut code = None;
        let mut from = None;
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--en" => common.en = PathBuf::from(args.next().ok_or("--en needs a file")?),
                "--langs-dir" => {
                    common.langs_dir =
                        PathBuf::from(args.next().ok_or("--langs-dir needs a directory")?)
                }
                "--code" => code = Some(args.next().ok_or("--code needs a language code")?),
                "--from" => from = Some(PathBuf::from(args.next().ok_or("--from needs a file")?)),
                other => return Err(format!("unknown argument {other:?}; try --help")),
            }
        }
        Ok(Self {
            common,
            code: code.ok_or("--code is required")?,
            from: from.ok_or("--from is required")?,
        })
    }
}

fn merge(options: MergeOptions) -> Result<(), String> {
    let english = options.common.english()?;
    let fragment = std::fs::read_to_string(&options.from)
        .map_err(|error| format!("cannot read {}: {error}", options.from.display()))?;
    let mut catalog = options.common.read_catalog(&options.code)?;
    let mut added = 0;
    let mut updated = 0;
    let mut ignored = Vec::new();
    for (msgid, msgstr) in parse_catalog(&fragment) {
        if !english.contains_key(&msgid) {
            ignored.push(msgid);
            continue;
        }
        if msgstr.trim().is_empty() {
            ignored.push(msgid);
            continue;
        }
        match catalog.insert(msgid, msgstr) {
            None => added += 1,
            Some(_) => updated += 1,
        }
    }
    let stats = stats(&english, &catalog);
    let out = options.common.catalog_path(&options.code);
    std::fs::write(&out, render_catalog(&options.code, &catalog, &stats))
        .map_err(|error| format!("cannot write {}: {error}", out.display()))?;
    println!(
        "{}: {added} added, {updated} updated, {} ignored; {} of {} msgids ({}) -> {}",
        options.code,
        ignored.len(),
        stats.translated,
        stats.total,
        stats.percent(),
        out.display()
    );
    if !ignored.is_empty() {
        return Err(format!(
            "{} fragment entries are not translatable msgids (for example {:?})",
            ignored.len(),
            ignored[0]
        ));
    }
    Ok(())
}

fn parse_langs(args: &mut impl Iterator<Item = String>) -> Result<Vec<String>, String> {
    let value = args.next().ok_or("--langs needs a comma-separated list")?;
    Ok(value
        .split(',')
        .map(str::trim)
        .filter(|code| !code.is_empty())
        .map(str::to_owned)
        .collect())
}

/// Parses a ROSM catalog into `msgid -> msgstr`.
fn parse_catalog(text: &str) -> BTreeMap<String, String> {
    let mut entries = BTreeMap::new();
    for line in text.lines() {
        let line = line.strip_suffix('\r').unwrap_or(line);
        if line.is_empty() {
            continue;
        }
        // A line without a TAB (a `#` comment) is not an entry; a msgid may
        // itself start with `#` (a Markdown heading in a help page).
        let Some((msgid, msgstr)) = split_unescaped_tab(line) else {
            continue;
        };
        let msgid = unescape(msgid);
        if !msgid.is_empty() {
            entries.entry(msgid).or_insert_with(|| unescape(msgstr));
        }
    }
    entries
}

/// Renders a catalog for `code`, deterministically sorted by msgid.
fn render_catalog(code: &str, matches: &BTreeMap<String, String>, stats: &Stats) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "# ROSM language catalog: {code}");
    let _ = writeln!(out, "# Format: msgid<TAB>msgstr (escapes: \\\\, \\t, \\n).");
    let _ = writeln!(
        out,
        "# Imported from JOSM's .lang files by tools/josm-translations; hand edits are kept."
    );
    let _ = writeln!(
        out,
        "# {} of {} English msgids translated ({}); the rest fall back to English.",
        stats.translated,
        stats.total,
        stats.percent()
    );
    for (msgid, msgstr) in matches {
        let _ = writeln!(out, "{}\t{}", escape(msgid), escape(msgstr));
    }
    out
}

/// Parses the single-string block of a JOSM `.lang` file.
///
/// The returned vector is positionally aligned with the English file: `None`
/// means the entry was not translated (length 0 or the `0xFFFE` marker).
fn parse_josm_singles(bytes: &[u8]) -> Result<Vec<Option<String>>, String> {
    let mut out = Vec::new();
    let mut offset = 0;
    loop {
        let length = read_u16(bytes, &mut offset)?;
        if length == 0xFFFF {
            break;
        }
        match length {
            0 => out.push(None),
            0xFFFE => out.push(None),
            _ => {
                let end = offset + length as usize;
                let raw = bytes
                    .get(offset..end)
                    .ok_or("string runs past the end of the file")?;
                offset = end;
                let text = std::str::from_utf8(raw)
                    .map_err(|error| format!("invalid UTF-8 string: {error}"))?;
                out.push(Some(text.to_owned()));
            }
        }
    }
    Ok(out)
}

fn read_u16(bytes: &[u8], offset: &mut usize) -> Result<u16, String> {
    let raw = bytes
        .get(*offset..*offset + 2)
        .ok_or("unexpected end of file")?;
    *offset += 2;
    Ok(u16::from_be_bytes([raw[0], raw[1]]))
}

fn language_name(code: &str) -> &'static str {
    match code {
        "de" => "Deutsch",
        "fr" => "Français",
        "es" => "Español",
        "nl" => "Nederlands",
        "it" => "Italiano",
        "pt_BR" => "Português (Brasil)",
        "ru" => "Русский",
        "he" => "עברית",
        "ar" => "العربية",
        "zh_CN" => "简体中文",
        "zh_TW" => "繁體中文",
        "ja" => "日本語",
        "pl" => "Polski",
        "cs" => "Čeština",
        _ => "translation",
    }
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

fn escape(text: &str) -> String {
    text.replace('\\', "\\\\")
        .replace('\t', "\\t")
        .replace('\n', "\\n")
        .replace('\r', "\\r")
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

    fn english() -> BTreeMap<String, String> {
        BTreeMap::from([
            ("Preferences".to_owned(), "Preferences".to_owned()),
            ("Apply".to_owned(), "Apply".to_owned()),
            ("Filter".to_owned(), "Filter".to_owned()),
            ("Opened {0}".to_owned(), "Opened {0}".to_owned()),
        ])
    }

    #[test]
    fn stats_count_translated_missing_stale_and_identical() {
        let catalog = parse_catalog(
            "Preferences\tEinstellungen\nApply\tApply\nGone\tWeg\nOpened {0}\t{1} geöffnet\n",
        );
        let stats = stats(&english(), &catalog);
        assert_eq!(stats.total, 4);
        assert_eq!(stats.translated, 3);
        assert_eq!(stats.missing, vec!["Filter".to_owned()]);
        assert_eq!(stats.stale, vec!["Gone".to_owned()]);
        assert_eq!(stats.identical, vec!["Apply".to_owned()]);
        assert_eq!(stats.bad_placeholders, vec!["Opened {0}".to_owned()]);
        assert_eq!(stats.percent(), "75%");
    }

    #[test]
    fn placeholders_are_compared_as_sets() {
        assert_eq!(placeholders("A {0} and {1} and {0}"), [0, 1].into());
        assert_eq!(placeholders("no placeholders"), [].into());
        assert_eq!(placeholders("{} {0:.1} {2,choice,0#a|1#b}"), [].into());
    }

    #[test]
    fn report_table_lists_every_language() {
        let catalog = parse_catalog("Preferences\tEinstellungen\n");
        let rows = vec![("de".to_owned(), stats(&english(), &catalog))];
        let report = render_report(&rows, &english(), Some(Path::new("josm/data")));
        assert!(
            report.contains("| Deutsch | `de` | 4 | 1 | 25% | `de.lang` |"),
            "{report}"
        );
        assert!(
            report.contains("| English (source) | `en` | 4 | 4 | 100% | - |"),
            "{report}"
        );
    }

    #[test]
    fn josm_pairs_are_read_positionally() {
        let bytes = josm_block(&[Some("Einstellungen"), None, Some("Apply")]);
        let entries = parse_josm_singles(&bytes).unwrap();
        assert_eq!(
            entries,
            vec![
                Some("Einstellungen".to_owned()),
                None,
                Some("Apply".to_owned())
            ]
        );
    }

    #[test]
    fn truncated_josm_files_are_errors() {
        assert!(parse_josm_singles(&[0x00]).is_err());
        let mut bytes = 5u16.to_be_bytes().to_vec();
        bytes.extend_from_slice(b"ab");
        assert!(parse_josm_singles(&bytes).is_err());
    }

    #[test]
    fn catalog_escapes_round_trip() {
        let matches = BTreeMap::from([
            ("Tab\there".to_owned(), "Tab\tdort".to_owned()),
            ("Line\nbreak".to_owned(), "Zeile\numbruch".to_owned()),
            ("Back\\slash".to_owned(), "Back\\slash".to_owned()),
        ]);
        let stats = Stats {
            total: 10,
            translated: 3,
            ..Stats::default()
        };
        let text = render_catalog("de", &matches, &stats);
        let parsed = parse_catalog(&text);
        assert_eq!(parsed, matches);
        assert!(text.contains("Tab\\there\tTab\\tdort"));
        assert!(text.contains("3 of 10 English msgids translated (30%)"));
    }

    #[test]
    fn merge_adds_and_updates_known_msgids_only() {
        let dir = temp_dir("merge");
        std::fs::create_dir_all(dir.join("lang")).unwrap();
        std::fs::write(
            dir.join("lang/en.lang"),
            "Preferences\tPreferences\nApply\tApply\n",
        )
        .unwrap();
        std::fs::write(dir.join("lang/de.lang"), "Preferences\tEinstellungen\n").unwrap();
        let fragment = dir.join("fragment.lang");
        std::fs::write(
            &fragment,
            "Apply\tAnwenden\nUnknown\tUnbekannt\nPreferences\tVoreinstellungen\n",
        )
        .unwrap();
        let error = merge(MergeOptions {
            common: Common {
                en: dir.join("lang/en.lang"),
                langs_dir: dir.join("lang"),
            },
            code: "de".to_owned(),
            from: fragment,
        })
        .unwrap_err();
        assert!(error.contains("Unknown"), "{error}");
        let catalog = parse_catalog(&std::fs::read_to_string(dir.join("lang/de.lang")).unwrap());
        assert_eq!(
            catalog.get("Preferences").map(String::as_str),
            Some("Voreinstellungen")
        );
        assert_eq!(catalog.get("Apply").map(String::as_str), Some("Anwenden"));
        assert!(!catalog.contains_key("Unknown"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn import_adds_josm_matches_without_dropping_hand_edits() {
        let dir = temp_dir("import");
        std::fs::create_dir_all(dir.join("lang")).unwrap();
        std::fs::create_dir_all(dir.join("josm")).unwrap();
        std::fs::write(
            dir.join("lang/en.lang"),
            "Preferences\tPreferences\nApply\tApply\nFilter\tFilter\n",
        )
        .unwrap();
        std::fs::write(dir.join("lang/de.lang"), "Preferences\tEinstellungen\n").unwrap();
        std::fs::write(
            dir.join("josm/en.lang"),
            josm_block(&[
                Some("Preferences"),
                Some("Apply"),
                Some("Filter"),
                Some("Unrelated"),
            ]),
        )
        .unwrap();
        std::fs::write(
            dir.join("josm/de.lang"),
            josm_block(&[
                Some("Voreinstellungen"),
                Some("Anwenden"),
                None,
                Some("Unabhängig"),
            ]),
        )
        .unwrap();
        let overrides = dir.join("overrides");
        std::fs::create_dir_all(&overrides).unwrap();
        std::fs::write(overrides.join("de.lang"), "Apply\tAnwenden (kuratiert)\n").unwrap();
        import(ImportOptions {
            common: Common {
                en: dir.join("lang/en.lang"),
                langs_dir: dir.join("lang"),
            },
            josm: dir.join("josm"),
            langs: vec!["de".to_owned()],
            overrides: Some(overrides),
            regenerate: false,
        })
        .unwrap();
        let catalog = parse_catalog(&std::fs::read_to_string(dir.join("lang/de.lang")).unwrap());
        assert_eq!(catalog.len(), 2, "{catalog:?}");
        assert_eq!(
            catalog.get("Preferences").map(String::as_str),
            Some("Einstellungen")
        );
        assert_eq!(
            catalog.get("Apply").map(String::as_str),
            Some("Anwenden (kuratiert)")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Builds the single-string block of one JOSM `.lang` file.
    fn josm_block(entries: &[Option<&str>]) -> Vec<u8> {
        let mut out = Vec::new();
        for value in entries {
            match value {
                None => out.extend_from_slice(&0u16.to_be_bytes()),
                Some(text) => {
                    out.extend_from_slice(&(text.len() as u16).to_be_bytes());
                    out.extend_from_slice(text.as_bytes());
                }
            }
        }
        out.extend_from_slice(&0xFFFFu16.to_be_bytes());
        out
    }

    fn temp_dir(name: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "josm-translations-{name}-{}-{nanos}",
            std::process::id()
        ))
    }
}
