//! A small MapCSS parser and evaluator for the JOSM validator rule subset.
//!
//! It supports the selector forms used by the simple rules in `deprecated.mapcss`,
//! `unnecessary.mapcss` and parts of `combinations.mapcss`: a base (`*`, `node`, `way`,
//! `relation`, `area`), key conditions (`[k]`, `[!k]`, `[k=v]`, `[k!=v]`) and the common
//! `throwWarning`/`throwError`/`throwOther`, `group`, `suggestAlternative` and fix declarations.
//! Child selectors, classes, pseudoclasses and regex/expression conditions are skipped (the
//! rule is not evaluated) rather than misinterpreted.

use crate::osm::Tags;
use crate::validate::Severity;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Base {
    Any,
    Node,
    Way,
    Relation,
    Area,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Cond {
    Present(String),
    Absent(String),
    Eq(String, String),
    Ne(String, String),
    Begin(String, String),
    End(String, String),
    Contains(String, String),
    OneOf(String, Vec<String>),
    ValueRegex { key: String, pattern: String, negated: bool },
    KeyRegex { pattern: String, negated: bool },
    TagCountEq(usize),
}

#[derive(Clone, Debug)]
pub struct Selector {
    pub base: Base,
    pub conditions: Vec<Cond>,
}

#[derive(Clone, Debug)]
pub struct Declaration {
    pub severity: Severity,
    pub text: String,
    pub group: Option<String>,
    pub suggestions: Vec<String>,
    pub fixable: bool,
}

#[derive(Clone, Debug)]
pub struct Rule {
    pub selectors: Vec<Selector>,
    pub declaration: Declaration,
}

impl Selector {
    pub fn matches(&self, kind: Kind, tags: &Tags) -> bool {
        if !base_matches(self.base, kind) {
            return false;
        }
        self.conditions.iter().all(|cond| cond_matches(cond, tags))
    }

    /// Resolves `{n.key}` / `{n.tag}` against this selector's conditions.
    fn resolve(&self, template: &str, tags: &Tags) -> String {
        let mut out = String::with_capacity(template.len());
        let mut rest = template;
        while let Some(start) = rest.find('{') {
            out.push_str(&rest[..start]);
            let Some(end) = rest[start..].find('}') else {
                out.push_str(&rest[start..]);
                return out;
            };
            let placeholder = &rest[start + 1..start + end];
            let mut resolved = None;
            if let Some((index, form)) = placeholder.split_once('.') {
                if let Ok(index) = index.parse::<usize>() {
                    if let Some(cond) = self.conditions.get(index) {
                        resolved = Some(match form {
                            "key" => cond_key(cond).to_string(),
                            "value" => cond_value(cond, tags),
                            "tag" => cond_tag(cond, tags),
                            _ => String::new(),
                        });
                    }
                }
            }
            match resolved {
                Some(value) => out.push_str(&value),
                None => {
                    out.push('{');
                    out.push_str(placeholder);
                    out.push('}');
                }
            }
            rest = &rest[start + end + 1..];
        }
        out.push_str(rest);
        out
    }
}

fn cond_key(cond: &Cond) -> &str {
    match cond {
        Cond::Present(key)
        | Cond::Absent(key)
        | Cond::Eq(key, _)
        | Cond::Ne(key, _)
        | Cond::Begin(key, _)
        | Cond::End(key, _)
        | Cond::Contains(key, _)
        | Cond::OneOf(key, _)
        | Cond::ValueRegex { key, .. } => key,
        Cond::KeyRegex { .. } | Cond::TagCountEq(_) => "",
    }
}

fn cond_matches(cond: &Cond, tags: &Tags) -> bool {
    match cond {
        Cond::Present(key) => tags.contains_key(key),
        Cond::Absent(key) => !tags.contains_key(key),
        Cond::Eq(key, value) => tags.get(key) == Some(value),
        Cond::Ne(key, value) => tags.get(key) != Some(value),
        Cond::Begin(key, value) => tags.get(key).is_some_and(|tag| tag.starts_with(value)),
        Cond::End(key, value) => tags.get(key).is_some_and(|tag| tag.ends_with(value)),
        Cond::Contains(key, value) => tags.get(key).is_some_and(|tag| tag.contains(value)),
        Cond::OneOf(key, values) => tags
            .get(key)
            .is_some_and(|tag| values.iter().any(|value| value == tag)),
        Cond::ValueRegex { key, pattern, negated } => {
            let matches = tags.get(key).is_some_and(|value| {
                fancy_regex::Regex::new(pattern)
                    .map(|regex| regex.is_match(value).unwrap_or(false))
                    .unwrap_or(false)
            });
            matches != *negated
        }
        Cond::KeyRegex { pattern, negated } => {
            let regex = fancy_regex::Regex::new(pattern).ok();
            let matches = regex.is_some_and(|regex| {
                tags.iter()
                    .any(|(key, _)| regex.is_match(key).unwrap_or(false))
            });
            matches != *negated
        }
        Cond::TagCountEq(count) => tags.len() == *count,
    }
}

/// `{n.value}`: the condition's tag value (`TagCondition.asTag`).
fn cond_value(cond: &Cond, tags: &Tags) -> String {
    match cond {
        Cond::Eq(_, value) | Cond::Ne(_, value) => value.clone(),
        Cond::Present(key)
        | Cond::Absent(key)
        | Cond::Begin(key, _)
        | Cond::End(key, _)
        | Cond::Contains(key, _)
        | Cond::OneOf(key, _)
        | Cond::ValueRegex { key, .. } => tags.get(key).unwrap_or("").to_string(),
        Cond::KeyRegex { .. } | Cond::TagCountEq(_) => String::new(),
    }
}

fn cond_tag(cond: &Cond, tags: &Tags) -> String {
    match cond {
        Cond::Eq(key, value) => format!("{key}={value}"),
        Cond::Ne(key, value) => format!("{key}={value}"),
        Cond::Present(key)
        | Cond::Begin(key, _)
        | Cond::End(key, _)
        | Cond::Contains(key, _)
        | Cond::OneOf(key, _)
        | Cond::ValueRegex { key, .. } => format!("{key}={}", tags.get(key).unwrap_or("")),
        Cond::Absent(key) => key.to_string(),
        Cond::KeyRegex { .. } | Cond::TagCountEq(_) => String::new(),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Node,
    Way,
    Relation { multipolygon: bool },
}

fn base_matches(base: Base, kind: Kind) -> bool {
    match base {
        Base::Any => true,
        Base::Node => kind == Kind::Node,
        Base::Way => kind == Kind::Way,
        Base::Relation => matches!(kind, Kind::Relation { .. }),
        Base::Area => kind == Kind::Way || matches!(kind, Kind::Relation { multipolygon: true }),
    }
}

impl Rule {
    /// The `(message, description, severity, fixable)` the rule yields for a primitive, one per
    /// matching selector (a rule with an OR list of selectors fires for each matching one, as in
    /// `MapCSSTagChecker`).
    pub fn evaluate_all(
        &self,
        kind: Kind,
        tags: &Tags,
    ) -> Vec<(String, Option<String>, Severity, bool)> {
        self.selectors
            .iter()
            .filter(|selector| selector.matches(kind, tags))
            .map(|selector| {
                let text = message_format_quotes(&selector.resolve(&self.declaration.text, tags));
                let mut description = text;
                if !self.declaration.suggestions.is_empty() {
                    description.push_str(", use ");
                    let suggestions: Vec<String> = self
                        .declaration
                        .suggestions
                        .iter()
                        .map(|suggestion| {
                            message_format_quotes(&selector.resolve(suggestion, tags))
                        })
                        .collect();
                    description.push_str(&suggestions.join(" or "));
                    description.push_str(" instead");
                }
                match &self.declaration.group {
                    Some(group) => (
                        group.clone(),
                        Some(description),
                        self.declaration.severity,
                        self.declaration.fixable,
                    ),
                    None => (
                        description,
                        None,
                        self.declaration.severity,
                        self.declaration.fixable,
                    ),
                }
            })
            .collect()
    }

    /// First matching selector, for tests and single-selector rules.
    #[allow(dead_code)]
    pub fn evaluate(
        &self,
        kind: Kind,
        tags: &Tags,
    ) -> Option<(String, Option<String>, Severity, bool)> {
        self.evaluate_all(kind, tags).into_iter().next()
    }
}

/// Parses a stylesheet, skipping rules with unsupported selectors/declarations.
pub fn parse_stylesheet(text: &str) -> Vec<Rule> {
    let text = strip_comments(text);
    let mut rules = Vec::new();
    let mut position = 0;
    while let Some(open) = text[position..].find('{') {
        let open = position + open;
        let selector_text = text[position..open].trim();
        let Some(close) = matching_brace(&text, open) else {
            break;
        };
        let block = &text[open + 1..close];
        position = close + 1;
        let Some(declaration) = parse_declaration(block) else {
            continue;
        };
        let selectors: Vec<Selector> = selector_text
            .split(',')
            .filter_map(|selector| parse_selector(selector.trim()))
            .collect();
        if selectors.is_empty() {
            continue;
        }
        rules.push(Rule {
            selectors,
            declaration,
        });
    }
    rules
}

fn strip_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let bytes = text.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'/' && bytes.get(index + 1) == Some(&b'*') {
            index += 2;
            while index + 1 < bytes.len() && !(bytes[index] == b'*' && bytes[index + 1] == b'/') {
                index += 1;
            }
            index += 2;
        } else {
            out.push(bytes[index] as char);
            index += 1;
        }
    }
    out
}

fn matching_brace(text: &str, open: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut depth = 0;
    let mut index = open;
    while index < bytes.len() {
        match bytes[index] {
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(index);
                }
            }
            _ => {}
        }
        index += 1;
    }
    None
}

fn parse_selector(text: &str) -> Option<Selector> {
    let mut chars = text.char_indices();
    let (_, first) = chars.next()?;
    let base = match first {
        '*' => Base::Any,
        _ => {
            let name_end = text
                .find(['[', ' ', '\t', '\n'])
                .unwrap_or(text.len());
            let base = match &text[..name_end] {
                "node" => Base::Node,
                "way" => Base::Way,
                "relation" => Base::Relation,
                "area" => Base::Area,
                _ => return None,
            };
            let rest = &text[name_end..];
            return parse_conditions(base, rest);
        }
    };
    parse_conditions(base, &text[first.len_utf8()..])
}

fn parse_conditions(base: Base, rest: &str) -> Option<Selector> {
    let mut conditions = Vec::new();
    let mut index = 0;
    while index < rest.len() {
        let remainder = rest[index..].trim_start();
        index = rest.len() - remainder.len();
        if remainder.is_empty() {
            break;
        }
        if !remainder.starts_with('[') {
            return None;
        }
        let end = condition_end(remainder)?;
        let content = remainder[1..end].trim();
        let condition = parse_condition(content)?;
        conditions.push(condition);
        index += end + 1;
    }
    Some(Selector { base, conditions })
}

fn condition_end(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut in_regex = false;
    let mut escaped = false;
    let mut index = 1;
    while index < bytes.len() {
        let c = bytes[index];
        if in_regex {
            if escaped {
                escaped = false;
            } else if c == b'\\' {
                escaped = true;
            } else if c == b'/' {
                in_regex = false;
            }
        } else if c == b']' {
            return Some(index);
        } else if c == b'/' {
            let mut previous_index = index - 1;
            while previous_index > 0 && bytes[previous_index].is_ascii_whitespace() {
                previous_index -= 1;
            }
            let previous = bytes[previous_index];
            if matches!(previous, b'[' | b'=' | b'~' | b'!') {
                in_regex = true;
            }
        }
        index += 1;
    }
    None
}

fn parse_condition(content: &str) -> Option<Cond> {
    let content = content.trim();
    if content.is_empty() {
        return None;
    }
    let normalized = content.replace(' ', "");
    if let Some(rest) = normalized.strip_prefix("eval(number_of_tags())=") {
        return rest.parse::<usize>().ok().map(Cond::TagCountEq);
    }
    if normalized.starts_with('/') && normalized.ends_with('/') && normalized.len() > 2 {
        return Some(Cond::KeyRegex {
            pattern: regex_body(&normalized),
            negated: false,
        });
    }
    if let Some(rest) = normalized.strip_prefix("!/") {
        if let Some(body) = rest.strip_suffix('/') {
            return Some(Cond::KeyRegex {
                pattern: body.replace("\\/", "/"),
                negated: true,
            });
        }
    }
    if let Some((key, value)) = normalized.split_once("=~") {
        if value.len() > 2 && value.starts_with('/') && value.ends_with('/') {
            return Some(Cond::ValueRegex {
                key: key.to_string(),
                pattern: regex_body(value),
                negated: false,
            });
        }
        return None;
    }
    if let Some((key, value)) = normalized.split_once("!~") {
        if value.len() > 2 && value.starts_with('/') && value.ends_with('/') {
            return Some(Cond::ValueRegex {
                key: key.to_string(),
                pattern: regex_body(value),
                negated: true,
            });
        }
        return None;
    }
    if let Some((key, value)) = normalized.split_once("!=") {
        if key.contains(['?', '*']) || value.is_empty() || value.starts_with('*') {
            return None;
        }
        return Some(Cond::Ne(key.to_string(), unquote(value)));
    }
    if let Some(key) = normalized.strip_prefix('!') {
        if !key.contains('=') && !key.contains(['?', '*']) {
            return Some(Cond::Absent(key.to_string()));
        }
        return None;
    }
    for (operator, kind) in [("^=", 0u8), ("$=", 1), ("*=", 2), ("~=", 3)] {
        if let Some((key, value)) = normalized.split_once(operator) {
            if key.contains(['?', '*']) || value.is_empty() {
                return None;
            }
            let value = unquote(value);
            return Some(match kind {
                0 => Cond::Begin(key.to_string(), value),
                1 => Cond::End(key.to_string(), value),
                2 => Cond::Contains(key.to_string(), value),
                _ => Cond::OneOf(
                    key.to_string(),
                    value.split(';').map(|part| part.trim().to_string()).collect(),
                ),
            });
        }
    }
    if let Some((key, value)) = normalized.split_once('=') {
        if key.contains(['?', '*']) || value.is_empty() || value.starts_with('*') {
            return None;
        }
        return Some(Cond::Eq(key.to_string(), unquote(value)));
    }
    if normalized.contains(['?', '*', '~', '/', '(', ')']) {
        return None;
    }
    Some(Cond::Present(normalized.to_string()))
}

fn regex_body(value: &str) -> String {
    value
        .trim_start_matches('/')
        .trim_end_matches('/')
        .replace("\\/", "/")
}

fn unquote(value: &str) -> String {
    value.trim_matches('"').trim_matches('\'').to_string()
}

fn parse_declaration(block: &str) -> Option<Declaration> {
    let mut severity = None;
    let mut text = None;
    let mut group = None;
    let mut suggestions = Vec::new();
    let mut fixable = false;
    for statement in split_statements(block) {
        let statement = statement.trim();
        if let Some(rest) = statement.strip_prefix("throwWarning:") {
            severity = Some(Severity::Warning);
            text = Some(parse_tr(rest)?);
        } else if let Some(rest) = statement.strip_prefix("throwError:") {
            severity = Some(Severity::Error);
            text = Some(parse_tr(rest)?);
        } else if let Some(rest) = statement.strip_prefix("throwOther:") {
            severity = Some(Severity::Other);
            text = Some(parse_tr(rest)?);
        } else if let Some(rest) = statement.strip_prefix("group:") {
            group = parse_tr(rest);
        } else if let Some(rest) = statement.strip_prefix("suggestAlternative:") {
            if let Some(value) = parse_tr(rest) {
                suggestions.push(value);
            }
        } else if statement.starts_with("fixAdd:")
            || statement.starts_with("fixRemove:")
            || statement.starts_with("fixChangeKey:")
        {
            fixable = true;
        }
    }
    Some(Declaration {
        severity: severity?,
        text: text?,
        group,
        suggestions,
        fixable,
    })
}

fn split_args(text: &str) -> Vec<String> {
    let mut result = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut depth = 0;
    for c in text.chars() {
        match quote {
            Some(q) => {
                current.push(c);
                if c == q {
                    quote = None;
                }
            }
            None => match c {
                '"' | '\'' => {
                    quote = Some(c);
                    current.push(c);
                }
                '(' => {
                    depth += 1;
                    current.push(c);
                }
                ')' => {
                    depth -= 1;
                    current.push(c);
                }
                ',' if depth == 0 => result.push(std::mem::take(&mut current)),
                _ => current.push(c),
            },
        }
    }
    result.push(current);
    result
}

fn split_statements(block: &str) -> Vec<String> {
    let mut result = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut depth = 0;
    for c in block.chars() {
        match quote {
            Some(q) => {
                current.push(c);
                if c == q {
                    quote = None;
                }
            }
            None => match c {
                '"' | '\'' => {
                    quote = Some(c);
                    current.push(c);
                }
                '(' => {
                    depth += 1;
                    current.push(c);
                }
                ')' => {
                    depth -= 1;
                    current.push(c);
                }
                ';' if depth == 0 => {
                    result.push(std::mem::take(&mut current));
                }
                _ => current.push(c),
            },
        }
    }
    if !current.trim().is_empty() {
        result.push(current);
    }
    result
}

/// Java `MessageFormat` quoting: `''` is one literal quote, a lone `'` starts a quoted
/// section that ends at the next lone `'` (an unterminated one quotes to the end).
fn message_format_quotes(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '\'' {
            if i + 1 < chars.len() && chars[i + 1] == '\'' {
                out.push('\'');
                i += 2;
            } else {
                i += 1;
                while i < chars.len() {
                    if chars[i] == '\'' {
                        if i + 1 < chars.len() && chars[i + 1] == '\'' {
                            out.push('\'');
                            i += 2;
                        } else {
                            i += 1;
                            break;
                        }
                    } else {
                        out.push(chars[i]);
                        i += 1;
                    }
                }
            }
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

/// Parses `tr("...", "...")` / `"..."` into the formatted text (Java MessageFormat applied).
fn parse_tr(text: &str) -> Option<String> {
    let text = text.trim().trim_end_matches(';').trim();
    let inner = if let Some(rest) = text.strip_prefix("tr(") {
        rest.strip_suffix(')')?
    } else if let Some(rest) = text.strip_prefix('"') {
        rest.strip_suffix('"')?
    } else {
        return None;
    };
    let args = split_args(inner)
        .into_iter()
        .map(|arg| arg.trim().trim_matches('"').to_string())
        .collect::<Vec<_>>();
    let template = args.first()?.clone();
    let mut out = template;
    for (index, arg) in args.iter().skip(1).enumerate() {
        out = out.replace(&format!("{{{index}}}"), arg);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_evaluates_deprecated_rule() {
        let rules = parse_stylesheet(
            r#"*[barrier=wire_fence] {
                throwWarning: tr("{0} is deprecated", "{0.tag}");
                group: tr("deprecated tagging");
                suggestAlternative: "barrier=fence + fence_type=chain_link";
                fixAdd: "barrier=fence";
            }"#,
        );
        assert_eq!(rules.len(), 1);
        let mut tags = Tags::new();
        tags.put("barrier", "wire_fence");
        let (message, description, severity, fixable) =
            rules[0].evaluate(Kind::Way, &tags).unwrap();
        assert_eq!(message, "deprecated tagging");
        assert_eq!(
            description.as_deref(),
            Some("barrier=wire_fence is deprecated, use barrier=fence + fence_type=chain_link instead")
        );
        assert_eq!(severity, Severity::Warning);
        assert!(fixable);
    }

    #[test]
    fn resolves_value_placeholder_and_message_format_quotes() {
        let rules = parse_stylesheet(
            r#"*[shop=yes] {
                throwWarning: tr("{0}={1} is unspecific. Please replace ''{1}'' by a specific value.", "{0.key}", "{0.value}");
            }"#,
        );
        let mut tags = Tags::new();
        tags.put("shop", "yes");
        let (text, _, severity, _) = rules[0].evaluate(Kind::Node, &tags).unwrap();
        assert_eq!(
            text,
            "shop=yes is unspecific. Please replace 'yes' by a specific value."
        );
        assert_eq!(severity, Severity::Warning);
    }

    #[test]
    fn parses_multi_condition_and_key_form() {
        let rules = parse_stylesheet(
            r#"*[color][!colour] {
                throwWarning: tr("{0} is deprecated", "{0.key}");
                group: tr("deprecated tagging");
            }"#,
        );
        let mut tags = Tags::new();
        tags.put("color", "red");
        let (_, description, _, _) = rules[0].evaluate(Kind::Node, &tags).unwrap();
        assert_eq!(description.as_deref(), Some("color is deprecated"));
        tags.put("colour", "red");
        assert!(rules[0].evaluate(Kind::Node, &tags).is_none());
    }

    #[test]
    fn parses_validator_stylesheets() {
        let deprecated = parse_stylesheet(include_str!(
            "../../../../resources/data/validator/deprecated.mapcss"
        ));
        assert!(deprecated.len() > 150, "parsed {} deprecated rules", deprecated.len());
        for (name, source) in [
            ("unnecessary", include_str!("../../../../resources/data/validator/unnecessary.mapcss")),
            ("numeric", include_str!("../../../../resources/data/validator/numeric.mapcss")),
            ("combinations", include_str!("../../../../resources/data/validator/combinations.mapcss")),
            ("addresses", include_str!("../../../../resources/data/validator/addresses.mapcss")),
            ("geometry", include_str!("../../../../resources/data/validator/geometry.mapcss")),
            ("highway", include_str!("../../../../resources/data/validator/highway.mapcss")),
            ("multiple", include_str!("../../../../resources/data/validator/multiple.mapcss")),
            ("relation", include_str!("../../../../resources/data/validator/relation.mapcss")),
            ("religion", include_str!("../../../../resources/data/validator/religion.mapcss")),
            ("wikipedia", include_str!("../../../../resources/data/validator/wikipedia.mapcss")),
        ] {
            assert!(!parse_stylesheet(source).is_empty(), "{name} parsed no rules");
        }
    }
}

