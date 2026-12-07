//! The Rust port of `src/org/openstreetmap/josm/io/OverpassDownloadReader.java`.
//!
//! One function: `fixQuery`, which rewrites Overpass QL output statements to a form JOSM
//! accepts (`out meta` keeping the optional `id`/`qt` modifier, and XML instead of CSV).
//! The two Java regexes are hand-written scanners, so no regex engine is needed.

#![forbid(unsafe_code)]

/// Port of `fixQuery` (`src/org/openstreetmap/josm/io/OverpassDownloadReader.java:424`).
///
/// Java: `query.replaceAll("out( body| skel| ids)?( id| qt)?;", "out meta$2;")`
/// then `.replaceAll("(?s)\\[out:(csv)[^\\]]*\\]", "[out:xml]")`.
pub fn fix_query(query: String) -> Result<String, String> {
    Ok(replace_out_csv(&replace_out_modes(&query)))
}

/// First replacement: `out( body| skel| ids)?( id| qt)?;` -> `out meta$2;`, leftmost, all
/// occurrences. `$2` is the second group (empty when it did not participate).
fn replace_out_modes(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < bytes.len() {
        if s[i..].starts_with("out") {
            let mut j = i + 3;
            for g in [" body", " skel", " ids"] {
                if s[j..].starts_with(g) {
                    j += g.len();
                    break;
                }
            }
            let mut second = "";
            for g in [" id", " qt"] {
                if s[j..].starts_with(g) {
                    j += g.len();
                    second = g;
                    break;
                }
            }
            if s[j..].starts_with(';') {
                out.push_str("out meta");
                out.push_str(second);
                out.push(';');
                i = j + 1;
                continue;
            }
        }
        // Not a match at i: copy one char (UTF-8 aware) and advance.
        let ch = s[i..].chars().next().expect("in bounds");
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Second replacement: `(?s)\[out:(csv)[^\]]*\]` -> `[out:xml]`, leftmost, all occurrences.
fn replace_out_csv(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(pos) = rest.find("[out:csv") {
        out.push_str(&rest[..pos]);
        let after = &rest[pos + "[out:csv".len()..];
        match after.find(']') {
            Some(close) => {
                out.push_str("[out:xml]");
                rest = &after[close + 1..];
            }
            None => {
                // No closing bracket: the regex cannot match here; keep the text and stop.
                out.push_str(&rest[pos..]);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fix(q: &str) -> String {
        fix_query(q.to_owned()).unwrap()
    }

    #[test]
    fn out_modes() {
        assert_eq!(fix("out;"), "out meta;");
        assert_eq!(fix("out body;"), "out meta;");
        assert_eq!(fix("out skel;"), "out meta;");
        assert_eq!(fix("out ids;"), "out meta;");
        assert_eq!(fix("out id;"), "out meta id;");
        assert_eq!(fix("out qt;"), "out meta qt;");
        assert_eq!(fix("out body id;"), "out meta id;");
        assert_eq!(fix("outout;"), "outout meta;");
        assert_eq!(fix("out bodygarbage;"), "out bodygarbage;");
        assert_eq!(fix("out body; out skel qt;"), "out meta; out meta qt;");
    }

    #[test]
    fn csv_to_xml() {
        assert_eq!(fix("[out:csv(::lat,::lon);]"), "[out:xml]");
        assert_eq!(fix("[out:csvx]"), "[out:xml]");
        assert_eq!(fix("[out:csv"), "[out:csv");
        assert_eq!(fix("[out:json];"), "[out:json];");
        assert_eq!(fix("[out:csv(a)]\n[out:csv(b)]"), "[out:xml]\n[out:xml]");
    }
}
