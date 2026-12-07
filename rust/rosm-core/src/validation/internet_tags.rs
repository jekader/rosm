//! Port of `org.openstreetmap.josm.data.validation.tests.InternetTags`, the
//! offline part: the URL and e-mail validators' syntax checks.
//!
//! The original uses Apache-commons-style validators (ported in
//! `data/validation/routines`) which check a URL's scheme, authority,
//! path/query/fragment character sets and a domain against the public suffix
//! list. The network check ("does the URL resolve?") is an online service and
//! is not ported. Neither is the full public-suffix list: a host needs a
//! dotted name with an alphabetic top-level label, or an IP address.

use crate::model::{DataSet, Tags};

use super::{Fix, Primitive, Severity, ValidationError};

const TEST_NAME: &str = "Internet tags";

/// Keys JOSM runs through the URL validator.
const URL_KEYS: &[&str] = &[
    "url",
    "source:url",
    "website",
    "contact:website",
    "heritage:website",
    "source:website",
];

/// Keys JOSM runs through the e-mail validator when the URL validator did
/// not already fail for the key.
const EMAIL_KEYS: &[&str] = &["email", "contact:email"];

pub(super) fn run(data: &DataSet) -> Vec<ValidationError> {
    let mut errors = Vec::new();
    for node in data.nodes.values().filter(|node| !node.deleted) {
        check(&mut errors, Primitive::Node(node.id), &node.tags);
    }
    for way in data.ways.values().filter(|way| !way.deleted) {
        check(&mut errors, Primitive::Way(way.id), &way.tags);
    }
    for relation in data.relations.values().filter(|relation| !relation.deleted) {
        check(
            &mut errors,
            Primitive::Relation(relation.id),
            &relation.tags,
        );
    }
    errors
}

fn check(errors: &mut Vec<ValidationError>, primitive: Primitive, tags: &Tags) {
    for (key, value) in tags.iter() {
        if URL_KEYS.contains(&key) {
            for part in value.split(';') {
                match check_url(part) {
                    Ok(()) => {}
                    Err(UrlProblem {
                        message,
                        backslashes,
                    }) => {
                        let mut error = ValidationError::new(
                            TEST_NAME,
                            format!("'{key}': {message}"),
                            None,
                            Severity::Warning,
                            vec![primitive],
                        );
                        if backslashes {
                            error.fixes.push(Fix::SetTag {
                                primitive,
                                key: key.to_owned(),
                                value: part.replace('\\', "/"),
                            });
                        }
                        errors.push(error);
                    }
                }
            }
        } else if EMAIL_KEYS.contains(&key) {
            for part in value.split(';') {
                if let Err(message) = check_email(part) {
                    errors.push(ValidationError::new(
                        TEST_NAME,
                        format!("'{key}': {message}"),
                        None,
                        Severity::Warning,
                        vec![primitive],
                    ));
                }
            }
        }
    }
}

/// One URL problem: the JOSM message plus whether the backslash auto-fix
/// applies.
#[derive(Clone, Debug, PartialEq, Eq)]
struct UrlProblem {
    message: String,
    backslashes: bool,
}

fn check_url(value: &str) -> Result<(), UrlProblem> {
    match validate_url(value) {
        Ok(()) => Ok(()),
        Err(UrlError::Protocol(scheme)) => {
            // JOSM retries a URL without a protocol as http://.
            match validate_url(&format!("http://{value}")) {
                Ok(()) => Ok(()),
                Err(error) => {
                    let _ = scheme;
                    Err(url_problem(value, error))
                }
            }
        }
        Err(error) => Err(url_problem(value, error)),
    }
}

fn url_problem(value: &str, error: UrlError) -> UrlProblem {
    if value.contains('\\') && validate_url(&value.replace('\\', "/")).is_ok() {
        return UrlProblem {
            message: "URL contains backslashes instead of slashes".to_owned(),
            backslashes: true,
        };
    }
    UrlProblem {
        message: error.message(),
        backslashes: false,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum UrlError {
    Protocol(Option<String>),
    Authority(String),
    Path(String),
    Query(String),
}

impl UrlError {
    fn message(&self) -> String {
        match self {
            Self::Protocol(scheme) => match scheme {
                Some(scheme) => format!("URL contains an invalid protocol: {scheme}"),
                None => "URL contains an invalid protocol: null".to_owned(),
            },
            Self::Authority(authority) => {
                format!("URL contains an invalid authority: {authority}")
            }
            Self::Path(path) => format!("URL contains an invalid path: {path}"),
            Self::Query(query) => format!("URL contains an invalid query: {query}"),
        }
    }
}

/// The URL validation itself, following `UrlValidator#isValid` with JOSM's
/// default options (`ALLOW_2_SLASHES`).
fn validate_url(value: &str) -> Result<(), UrlError> {
    let (scheme, authority, path, query) = split_url(value);
    let scheme = match scheme {
        Some(scheme)
            if !scheme.is_empty()
                && scheme
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_alphabetic())
                && scheme
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.')) =>
        {
            Some(scheme.to_ascii_lowercase())
        }
        _ => None,
    };
    let Some(scheme) = scheme else {
        return Err(UrlError::Protocol(None));
    };
    if !matches!(scheme.as_str(), "http" | "https" | "ftp" | "file") {
        return Err(UrlError::Protocol(Some(scheme)));
    }
    if scheme == "file" {
        if authority.is_some_and(|authority| authority.contains(':')) {
            return Err(UrlError::Authority(
                authority.unwrap_or_default().to_owned(),
            ));
        }
    } else {
        validate_authority(authority.unwrap_or(""))?;
    }
    if !validate_path(path.unwrap_or("")) {
        return Err(UrlError::Path(path.unwrap_or("").to_owned()));
    }
    if let Some(query) = query
        && query.chars().any(char::is_control)
    {
        return Err(UrlError::Query(query.to_owned()));
    }
    Ok(())
}

/// Splits like the Java `URL_REGEX`: scheme, authority, path, query,
/// fragment (the fragment is not used by the checks).
fn split_url(value: &str) -> (Option<&str>, Option<&str>, Option<&str>, Option<&str>) {
    let mut rest = value;
    let mut scheme = None;
    if let Some(index) = rest.find(':') {
        let before = &rest[..index];
        if !before.contains(['/', '?', '#']) {
            scheme = Some(before);
            rest = &rest[index + 1..];
        }
    }
    let mut authority = None;
    if let Some(after) = rest.strip_prefix("//") {
        let end = after.find(['/', '?', '#']).unwrap_or(after.len());
        authority = Some(&after[..end]);
        rest = &after[end..];
    }
    let end = rest.find(['?', '#']).unwrap_or(rest.len());
    let path = &rest[..end];
    rest = &rest[end..];
    let mut query = None;
    if let Some(after) = rest.strip_prefix('?') {
        let end = after.find('#').unwrap_or(after.len());
        query = Some(&after[..end]);
    }
    (scheme, authority, Some(path), query)
}

fn validate_authority(authority: &str) -> Result<(), UrlError> {
    let invalid = || Err(UrlError::Authority(authority.to_owned()));
    if authority.is_empty() {
        return invalid();
    }
    // userinfo@host:port
    let host_port = match authority.rsplit_once('@') {
        Some((userinfo, rest)) => {
            if userinfo.is_empty() || !userinfo.chars().all(is_userinfo_char) {
                return invalid();
            }
            rest
        }
        None => authority,
    };
    // [IPv6]:port
    if let Some(rest) = host_port.strip_prefix('[') {
        let Some((address, after)) = rest.split_once(']') else {
            return invalid();
        };
        if !is_ipv6(address) {
            return invalid();
        }
        if let Some(port) = after.strip_prefix(':') {
            if !port.chars().all(|c| c.is_ascii_digit()) {
                return invalid();
            }
        } else if !after.is_empty() {
            return invalid();
        }
        return Ok(());
    }
    let (host, port) = match host_port.rsplit_once(':') {
        Some((host, port)) => (host, Some(port)),
        None => (host_port, None),
    };
    if let Some(port) = port
        && !port.chars().all(|c| c.is_ascii_digit())
    {
        return invalid();
    }
    if !is_valid_host(host) && !is_ipv4(host) {
        return invalid();
    }
    Ok(())
}

fn is_userinfo_char(c: char) -> bool {
    c.is_ascii_alphanumeric()
        || matches!(
            c,
            '%' | '-'
                | '.'
                | '_'
                | '~'
                | '!'
                | '$'
                | '&'
                | '\''
                | '('
                | ')'
                | '*'
                | '+'
                | ','
                | ';'
                | '='
                | ':'
        )
}

fn is_valid_host(host: &str) -> bool {
    if host.is_empty() || host.len() > 253 {
        return false;
    }
    let labels: Vec<&str> = host.split('.').collect();
    if labels.len() < 2 {
        // JOSM only allows single-label hosts with ALLOW_LOCAL_URLS.
        return false;
    }
    for label in &labels {
        if label.is_empty() || label.len() > 63 {
            return false;
        }
        if label.starts_with('-') || label.ends_with('-') {
            return false;
        }
        if !label
            .chars()
            .all(|c| c.is_alphanumeric() || c == '-' || c == '_')
        {
            return false;
        }
    }
    let tld = labels[labels.len() - 1];
    tld.len() >= 2 && tld.chars().all(|c| c.is_alphabetic())
}

fn is_ipv4(value: &str) -> bool {
    let parts: Vec<&str> = value.split('.').collect();
    parts.len() == 4
        && parts.iter().all(|part| {
            !part.is_empty()
                && part.len() <= 3
                && part.chars().all(|c| c.is_ascii_digit())
                && part.parse::<u16>().is_ok_and(|number| number <= 255)
        })
}

fn is_ipv6(value: &str) -> bool {
    !value.is_empty()
        && value.contains(':')
        && value
            .chars()
            .all(|c| c.is_ascii_hexdigit() || c == ':' || c == '.')
}

fn validate_path(path: &str) -> bool {
    if !path.is_empty() && !path.starts_with('/') {
        return false;
    }
    path.chars().all(|c| {
        c.is_alphanumeric()
            || matches!(
                c,
                '/' | '-'
                    | '_'
                    | ':'
                    | '@'
                    | '&'
                    | '?'
                    | '='
                    | '+'
                    | ','
                    | '.'
                    | '!'
                    | '~'
                    | '*'
                    | '\''
                    | '%'
                    | '$'
                    | ';'
                    | '('
                    | ')'
            )
    }) && !path.split('/').any(|segment| segment == "..")
}

/// The e-mail syntax checks of `EmailValidator#isValid` (`allowLocal` and
/// `allowTld` are false, like JOSM's singleton).
pub fn check_email(value: &str) -> Result<(), String> {
    const INVALID: &str = "E-mail address is invalid";
    if value.ends_with('.') {
        return Err(INVALID.to_owned());
    }
    let value = value.trim();
    let Some((user, domain)) = value.rsplit_once('@') else {
        return Err(INVALID.to_owned());
    };
    if user.is_empty() || domain.is_empty() || user.contains('@') || domain.contains('@') {
        return Err(INVALID.to_owned());
    }
    if !is_valid_email_user(user) {
        return Err(format!(
            "E-mail address contains an invalid username: {user}"
        ));
    }
    if !is_valid_email_domain(domain) {
        return Err(format!(
            "E-mail address contains an invalid domain: {domain}"
        ));
    }
    Ok(())
}

fn is_valid_email_user(user: &str) -> bool {
    if user.len() > 64 {
        return false;
    }
    if user.starts_with('"') && user.ends_with('"') && user.len() >= 2 {
        let inner = &user[1..user.len() - 1];
        return !inner.contains('"') || inner.contains("\\\"");
    }
    if user.starts_with('.') || user.ends_with('.') || user.contains("..") {
        return false;
    }
    user.chars().all(|c| {
        c.is_alphanumeric()
            || matches!(
                c,
                '!' | '#'
                    | '$'
                    | '%'
                    | '&'
                    | '\''
                    | '*'
                    | '+'
                    | '-'
                    | '/'
                    | '='
                    | '?'
                    | '^'
                    | '_'
                    | '`'
                    | '{'
                    | '|'
                    | '}'
                    | '~'
                    | '.'
            )
    })
}

fn is_valid_email_domain(domain: &str) -> bool {
    if let Some(inner) = domain
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
    {
        return is_ipv4(inner) || is_ipv6(inner);
    }
    is_valid_host(domain)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn errors(xml: &str) -> Vec<ValidationError> {
        let data = crate::xml::parse_str(xml);
        run(&data)
    }

    #[test]
    fn valid_urls_and_emails_are_accepted() {
        let found = errors(
            "<osm version='0.6'>
               <node id='1' lat='1' lon='1'>
                 <tag k='website' v='https://www.openstreetmap.org'/>
                 <tag k='email' v='mail@example.com'/>
               </node>
             </osm>",
        );
        assert!(found.is_empty(), "{found:?}");
    }

    #[test]
    fn a_url_without_a_protocol_is_retried_as_http() {
        assert!(validate_url("www.example.com/path").is_err());
        assert!(check_url("www.example.com/path").is_ok());
        assert!(check_url("ftp://example.com/file").is_ok());
        assert!(check_url("https://example.com:8080/a?b=c#d").is_ok());
        assert!(check_url("http://127.0.0.1:8111/oauth_authorization").is_ok());
        assert!(check_url("http://[::1]:8111/cb").is_ok());
    }

    #[test]
    fn bad_urls_are_reported() {
        assert!(check_url("http://exa mple.com").is_err());
        assert!(check_url("http://example").is_err());
        assert!(check_url("http://example.com/../etc").is_err());
        assert!(check_url("gopher://example.com").is_err());
        assert!(check_url("http://example.com/a b").is_err());
        assert!(check_url("").is_err());
    }

    #[test]
    fn a_url_with_backslashes_gets_a_fix() {
        let found = errors(
            "<osm version='0.6'>
               <way id='10'><nd ref='1'/><nd ref='2'/>
                 <tag k='website' v='http://example.com/a\\b'/>
               </way>
             </osm>",
        );
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(
            found[0].message,
            "'website': URL contains backslashes instead of slashes"
        );
        assert_eq!(
            found[0].fixes,
            vec![Fix::SetTag {
                primitive: Primitive::Way(10),
                key: "website".to_owned(),
                value: "http://example.com/a/b".to_owned(),
            }]
        );
    }

    #[test]
    fn invalid_tags_are_reported_per_semicolon_part() {
        let found = errors(
            "<osm version='0.6'>
               <node id='1' lat='1' lon='1'>
                 <tag k='contact:website' v='https://ok.test;not a url'/>
                 <tag k='contact:email' v='good@example.com;bad@'/>
               </node>
             </osm>",
        );
        assert_eq!(found.len(), 2, "{found:?}");
        assert!(found[0].message.starts_with("'contact:website':"));
        assert!(found[1].message.starts_with("'contact:email':"));
    }

    #[test]
    fn email_syntax_is_checked() {
        assert!(check_email("mail@example.com").is_ok());
        assert!(check_email("first.last+tag@example.co.uk").is_ok());
        assert!(check_email("user@[127.0.0.1]").is_ok());
        assert!(check_email("mail@example.com.").is_err());
        assert!(check_email("mail@").is_err());
        assert!(check_email("no at sign").is_err());
        assert!(check_email("a b@example.com").is_err());
        assert!(check_email("mail@example").is_err());
        assert!(check_email("mail@exa mple.com").is_err());
        assert!(
            check_email(&format!("{}@example.com", "a".repeat(65)))
                .unwrap_err()
                .contains("invalid username")
        );
    }
}
