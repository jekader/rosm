//! Port of `org.openstreetmap.josm.data.validation.routines`: the Apache Commons
//! Validator routines JOSM uses for internet-related tags (URL, e-mail, domain and IP
//! address validation), reduced to the parts `InternetTags` calls.
//!
//! The regexes are Java `Pattern` syntax translated to `fancy-regex`: Java's POSIX
//! `\p{Alnum}`/`\p{Alpha}` classes are ASCII without `UNICODE_CHARACTER_CLASS`, `\d`/`\s`
//! are ASCII too, and Java's `matches()` is emulated by anchoring every pattern.
//!
//! `DomainValidator.unicodeToASCII` is Java's `IDN.toASCII`, i.e. IDNA2003 nameprep plus
//! punycode. This port lowercases and punycode-encodes labels (RFC 3492) and rejects
//! labels that cannot be a host name; the full nameprep mapping table is not reproduced.

mod tlds;

use std::sync::OnceLock;

use fancy_regex::Regex;

/// Compiles a Java pattern for `Matcher.matches()` (the whole input must match).
fn full_pattern(pattern: &str) -> Regex {
    Regex::new(&format!("^(?:{})$", pattern)).expect("valid regex")
}

fn full_match(pattern: &Regex, text: &str) -> bool {
    pattern.is_match(text).unwrap_or(false)
}

// ---------------------------------------------------------------------------------------
// RegexValidator
// ---------------------------------------------------------------------------------------

/// `RegexValidator`: matches a value against one of a set of patterns.
pub struct RegexValidator {
    patterns: Vec<Regex>,
}

impl RegexValidator {
    pub fn new(patterns: &[&str]) -> RegexValidator {
        RegexValidator {
            patterns: patterns
                .iter()
                .map(|pattern| full_pattern(pattern))
                .collect(),
        }
    }

    pub fn is_valid(&self, value: Option<&str>) -> bool {
        let Some(value) = value else {
            return false;
        };
        self.patterns
            .iter()
            .any(|pattern| full_match(pattern, value))
    }

    /// `RegexValidator.match`: the matched groups 1..N, `None` for a group that did not
    /// participate (Java returns `null` there).
    pub fn match_groups(&self, value: &str) -> Option<Vec<Option<String>>> {
        for pattern in &self.patterns {
            if let Ok(Some(captures)) = pattern.captures(value) {
                return Some(
                    (1..captures.len())
                        .map(|index| captures.get(index).map(|m| m.as_str().to_string()))
                        .collect(),
                );
            }
        }
        None
    }
}

// ---------------------------------------------------------------------------------------
// InetAddressValidator
// ---------------------------------------------------------------------------------------

/// `InetAddressValidator`: IPv4/IPv6 address syntax.
#[derive(Default)]
pub struct InetAddressValidator {
    ipv4: Option<RegexValidator>,
}

impl InetAddressValidator {
    pub fn instance() -> &'static InetAddressValidator {
        static INSTANCE: OnceLock<InetAddressValidator> = OnceLock::new();
        INSTANCE.get_or_init(|| InetAddressValidator {
            ipv4: Some(RegexValidator::new(&[
                r"^(\d{1,3})\.(\d{1,3})\.(\d{1,3})\.(\d{1,3})$",
            ])),
        })
    }

    pub fn is_valid(&self, value: &str) -> bool {
        self.is_valid_inet4(value) || self.is_valid_inet6(value)
    }

    /// `InetAddressValidator.isValidInet4Address`.
    pub fn is_valid_inet4(&self, value: &str) -> bool {
        let validator = self.ipv4.as_ref().expect("ipv4 validator");
        let Some(groups) = validator.match_groups(value) else {
            return false;
        };
        for group in groups {
            let Some(segment) = group else {
                return false;
            };
            if segment.is_empty() {
                return false;
            }
            let Ok(number) = segment.parse::<i32>() else {
                return false;
            };
            if number > 255 {
                return false;
            }
            if segment.len() > 1 && segment.starts_with('0') {
                return false;
            }
        }
        true
    }

    /// `InetAddressValidator.isValidInet6Address`.
    pub fn is_valid_inet6(&self, value: &str) -> bool {
        let contains_compressed_zeroes = value.contains("::");
        if contains_compressed_zeroes && value.find("::") != value.rfind("::") {
            return false;
        }
        if (value.starts_with(':') && !value.starts_with("::"))
            || (value.ends_with(':') && !value.ends_with("::"))
        {
            return false;
        }
        let mut octets: Vec<&str> = java_split_colon(value);
        if contains_compressed_zeroes {
            if value.ends_with("::") {
                // String.split() drops ending empty segments
                octets.push("");
            } else if value.starts_with("::") && !octets.is_empty() {
                octets.remove(0);
            }
        }
        if octets.len() > 8 {
            return false;
        }
        let mut valid_octets = 0i32;
        let mut empty_octets = 0;
        for (index, octet) in octets.iter().enumerate() {
            if octet.is_empty() {
                empty_octets += 1;
                if empty_octets > 1 {
                    return false;
                }
            } else {
                empty_octets = 0;
                if octet.contains('.') {
                    if !value.ends_with(*octet) {
                        return false;
                    }
                    if index > octets.len() - 1 || index > 6 {
                        // IPV4 occupies last two octets
                        return false;
                    }
                    if !self.is_valid_inet4(octet) {
                        return false;
                    }
                    valid_octets += 2;
                    continue;
                }
                if octet.len() > 4 {
                    return false;
                }
                let Ok(number) = i64::from_str_radix(octet, 16) else {
                    return false;
                };
                if !(0..=0xffff).contains(&number) {
                    return false;
                }
            }
            valid_octets += 1;
        }
        valid_octets >= 8 || contains_compressed_zeroes
    }
}

/// Java's `String.split(":")`: trailing empty segments are removed.
fn java_split_colon(value: &str) -> Vec<&str> {
    let mut parts: Vec<&str> = value.split(':').collect();
    while parts.last() == Some(&"") {
        parts.pop();
    }
    parts
}

// ---------------------------------------------------------------------------------------
// DomainValidator
// ---------------------------------------------------------------------------------------

/// `DomainValidator`: host name syntax plus the IANA TLD tables.
pub struct DomainValidator {
    allow_local: bool,
}

impl DomainValidator {
    pub fn instance(allow_local: bool) -> DomainValidator {
        DomainValidator { allow_local }
    }

    /// `DomainValidator.isValid`: a domain with a known TLD, or (when local addresses are
    /// allowed) a single host label.
    pub fn is_valid(&self, domain: &str) -> bool {
        let ascii_domain = unicode_to_ascii(domain);
        if ascii_domain.chars().count() > 253 {
            return false;
        }
        if let Some(top_label) = domain_name_match(&ascii_domain) {
            return self.is_valid_tld(top_label);
        }
        self.allow_local && is_hostname(&ascii_domain)
    }

    /// `DomainValidator.isValidTld`.
    pub fn is_valid_tld(&self, tld: &str) -> bool {
        let ascii_tld = unicode_to_ascii(tld);
        if self.allow_local && is_valid_local_tld(&ascii_tld) {
            return true;
        }
        is_valid_infrastructure_tld(&ascii_tld)
            || is_valid_generic_tld(&ascii_tld)
            || is_valid_country_code_tld(&ascii_tld)
    }
}

fn is_valid_infrastructure_tld(tld: &str) -> bool {
    let key = chomp_leading_dot(&unicode_to_ascii(tld).to_lowercase());
    array_contains(tlds::INFRASTRUCTURE_TLDS, &key)
}

fn is_valid_generic_tld(tld: &str) -> bool {
    let key = chomp_leading_dot(&unicode_to_ascii(tld).to_lowercase());
    array_contains(tlds::GENERIC_TLDS, &key)
}

fn is_valid_country_code_tld(tld: &str) -> bool {
    let key = chomp_leading_dot(&unicode_to_ascii(tld).to_lowercase());
    array_contains(tlds::COUNTRY_CODE_TLDS, &key)
}

fn is_valid_local_tld(tld: &str) -> bool {
    let key = chomp_leading_dot(&unicode_to_ascii(tld).to_lowercase());
    array_contains(tlds::LOCAL_TLDS, &key)
}

fn chomp_leading_dot(value: &str) -> String {
    value.strip_prefix('.').unwrap_or(value).to_string()
}

/// Java's `Arrays.binarySearch` on a sorted `String[]`, including its behaviour on an
/// array that is not perfectly sorted.
fn array_contains(sorted: &[&str], key: &str) -> bool {
    let mut low: i64 = 0;
    let mut high = sorted.len() as i64 - 1;
    while low <= high {
        let mid = (low + high) >> 1;
        match key.cmp(sorted[mid as usize]) {
            std::cmp::Ordering::Less => high = mid - 1,
            std::cmp::Ordering::Greater => low = mid + 1,
            std::cmp::Ordering::Equal => return true,
        }
    }
    false
}

/// `DOMAIN_NAME_REGEX` match: every label but the last is a `domainlabel`, the last is a
/// `toplabel` (a trailing dot is allowed). Returns the top label.
fn domain_name_match(domain: &str) -> Option<&str> {
    let trimmed = domain.strip_suffix('.').unwrap_or(domain);
    let mut labels: Vec<&str> = trimmed.split('.').collect();
    if labels.len() < 2 {
        return None;
    }
    let top = labels.pop()?;
    if !labels.iter().all(|label| is_domain_label(label)) {
        return None;
    }
    if !is_top_label(top) {
        return None;
    }
    Some(top)
}

fn is_hostname(host: &str) -> bool {
    is_domain_label(host)
}

fn ascii_alnum(byte: u8) -> bool {
    byte.is_ascii_alphanumeric()
}

fn is_domain_label(label: &str) -> bool {
    let bytes = label.as_bytes();
    if bytes.is_empty() || bytes.len() > 63 {
        return false;
    }
    if !ascii_alnum(bytes[0]) || !ascii_alnum(bytes[bytes.len() - 1]) {
        return false;
    }
    bytes[1..bytes.len().saturating_sub(1)]
        .iter()
        .all(|byte| ascii_alnum(*byte) || *byte == b'-')
}

fn is_top_label(label: &str) -> bool {
    let bytes = label.as_bytes();
    if bytes.is_empty() || bytes.len() > 63 {
        return false;
    }
    if !bytes[0].is_ascii_alphabetic() || !ascii_alnum(bytes[bytes.len() - 1]) {
        return false;
    }
    bytes[1..bytes.len().saturating_sub(1)]
        .iter()
        .all(|byte| ascii_alnum(*byte) || *byte == b'-')
}

/// `DomainValidator.isOnlyASCII`.
fn is_only_ascii(value: &str) -> bool {
    value.is_ascii()
}

/// `DomainValidator.unicodeToASCII`: punycode conversion, or the original input when the
/// conversion fails.
pub fn unicode_to_ascii(input: &str) -> String {
    if is_only_ascii(input) {
        return input.to_string();
    }
    match idn_to_ascii(input) {
        Ok(ascii) => ascii,
        Err(()) => input.to_string(),
    }
}

const DOT_CHARS: [char; 4] = ['.', '\u{3002}', '\u{FF0E}', '\u{FF61}'];

/// The IDNA `toASCII` operation on a domain: split on the four dot characters, encode each
/// label, and keep a trailing root dot.
fn idn_to_ascii(input: &str) -> Result<String, ()> {
    let ends_with_dot = input.chars().last().is_some_and(|c| DOT_CHARS.contains(&c));
    let labels: Vec<&str> = input.split(|c: char| DOT_CHARS.contains(&c)).collect();
    let mut encoded = Vec::new();
    for (index, label) in labels.iter().enumerate() {
        if label.is_empty() {
            // The root label after a trailing dot is the only legal empty label.
            if index + 1 == labels.len() && ends_with_dot {
                continue;
            }
            return Err(());
        }
        encoded.push(encode_label(label)?);
    }
    let mut result = encoded.join(".");
    if ends_with_dot {
        result.push('.');
    }
    Ok(result)
}

/// One label through nameprep-ish lowercasing plus punycode. Like `java.net.IDN`, ASCII
/// labels are passed through untouched (hyphens, underscores and spaces included).
fn encode_label(label: &str) -> Result<String, ()> {
    if label.is_ascii() {
        if label.len() > 63 {
            return Err(());
        }
        return Ok(label.to_string());
    }
    let lower = label.to_lowercase();
    for c in lower.chars() {
        if (c as u32) < 128 && !(c.is_ascii_alphanumeric() || c == '-') {
            return Err(());
        }
    }
    let encoded = punycode_encode(&lower).ok_or(())?;
    let result = format!("xn--{encoded}");
    if result.len() > 63 || result.starts_with('-') || result.ends_with('-') {
        return Err(());
    }
    Ok(result)
}

/// RFC 3492 punycode encoder (no parameters, lowercase digits).
fn punycode_encode(input: &str) -> Option<String> {
    const BASE: u64 = 36;
    const TMIN: u64 = 1;
    const TMAX: u64 = 26;
    const INITIAL_BIAS: u64 = 72;
    const INITIAL_N: u32 = 128;

    let code_points: Vec<u32> = input.chars().map(|c| c as u32).collect();
    let mut output = String::new();
    for &code_point in &code_points {
        if code_point < 128 {
            output.push(char::from_u32(code_point)?);
        }
    }
    let basic = output.len() as u64;
    let mut handled = basic;
    if basic > 0 {
        output.push('-');
    }
    let mut n = INITIAL_N;
    let mut delta: u64 = 0;
    let mut bias = INITIAL_BIAS;
    while handled < code_points.len() as u64 {
        let m = code_points.iter().copied().filter(|&c| c >= n).min()?;
        delta = delta.checked_add(u64::from(m - n) * (handled + 1))?;
        n = m;
        for &code_point in &code_points {
            if code_point < n {
                delta = delta.checked_add(1)?;
            }
            if code_point == n {
                let mut q = delta;
                let mut k = BASE;
                loop {
                    let t = if k <= bias {
                        TMIN
                    } else if k >= bias + TMAX {
                        TMAX
                    } else {
                        k - bias
                    };
                    if q < t {
                        break;
                    }
                    let digit = t + (q - t) % (BASE - t);
                    output.push(punycode_digit(digit as u32)?);
                    q = (q - t) / (BASE - t);
                    k += BASE;
                }
                output.push(punycode_digit(q as u32)?);
                bias = adapt(delta, handled + 1, handled == basic);
                delta = 0;
                handled += 1;
            }
        }
        delta = delta.checked_add(1)?;
        n = n.checked_add(1)?;
    }
    Some(output)
}

fn punycode_digit(digit: u32) -> Option<char> {
    match digit {
        0..=25 => char::from_u32(u32::from(b'a') + digit),
        26..=35 => char::from_u32(u32::from(b'0') + digit - 26),
        _ => None,
    }
}

fn adapt(mut delta: u64, num_points: u64, first_time: bool) -> u64 {
    delta = if first_time { delta / 700 } else { delta / 2 };
    delta += delta / num_points;
    let mut k = 0;
    while delta > ((36 - 1) * 26) / 2 {
        delta /= 36 - 1;
        k += 36;
    }
    k + (36 * delta) / (delta + 38)
}

// ---------------------------------------------------------------------------------------
// UrlValidator
// ---------------------------------------------------------------------------------------

pub const ALLOW_ALL_SCHEMES: u64 = 1 << 0;
pub const ALLOW_2_SLASHES: u64 = 1 << 1;
pub const NO_FRAGMENTS: u64 = 1 << 2;
pub const ALLOW_LOCAL_URLS: u64 = 1 << 3;

const URL_REGEX: &str = r"^(([^:/?#]+):)?(//([^/?#]*))?([^?#]*)(\?([^#]*))?(#(.*))?";
const SCHEME_REGEX: &str = r"^[a-zA-Z][a-zA-Z0-9+\-.]*";
// userinfo = *( unreserved / pct-encoded / sub-delims / ":" )
// Java parses `[a-zA-Z0-9%-._...]` as a `%`-to-`.` range, so the class is written out.
const AUTHORITY_REGEX: &str = r"(?:\[([0-9a-fA-F:]+)]|(?:(?:[a-zA-Z0-9%&'()*+,\-._~!$;=]+:[a-zA-Z0-9%&'()*+,\-._~!$;=]*@)?([a-zA-Z0-9.-]*)))(:[0-9]*)?(.*)?";
const PATH_REGEX: &str = r"^(/[-a-zA-Z0-9_:@&?=+,.!/~*'%$_;()]*)?$";

/// `UrlValidator`: RFC 2396-style URL syntax with TLD-checked authorities.
pub struct UrlValidator {
    options: u64,
    /// Lower-case allowed schemes; empty when `ALLOW_ALL_SCHEMES` is on.
    allowed_schemes: Vec<String>,
    authority_validator: Option<RegexValidator>,
    url_pattern: Regex,
    scheme_pattern: Regex,
    authority_pattern: Regex,
    path_pattern: Regex,
}

impl UrlValidator {
    pub fn new(options: u64) -> UrlValidator {
        Self::with_schemes(&["http", "https", "ftp"], None, options)
    }

    /// The singleton used by `InternetTags`: default schemes, `ALLOW_2_SLASHES`.
    pub fn instance() -> &'static UrlValidator {
        static INSTANCE: OnceLock<UrlValidator> = OnceLock::new();
        INSTANCE.get_or_init(|| UrlValidator::new(ALLOW_2_SLASHES))
    }

    pub fn with_schemes(
        schemes: &[&str],
        authority_validator: Option<RegexValidator>,
        options: u64,
    ) -> UrlValidator {
        let allowed_schemes = if options & ALLOW_ALL_SCHEMES != 0 {
            Vec::new()
        } else {
            schemes.iter().map(|scheme| scheme.to_lowercase()).collect()
        };
        UrlValidator {
            options,
            allowed_schemes,
            authority_validator,
            url_pattern: Regex::new(URL_REGEX).expect("url regex"),
            scheme_pattern: full_pattern(SCHEME_REGEX),
            authority_pattern: full_pattern(AUTHORITY_REGEX),
            path_pattern: full_pattern(PATH_REGEX),
        }
    }

    fn is_on(&self, flag: u64) -> bool {
        self.options & flag > 0
    }

    fn is_off(&self, flag: u64) -> bool {
        self.options & flag == 0
    }

    /// `UrlValidator.isValid`; on failure the message is the Java `getErrorMessage()`.
    pub fn check(&self, value: &str) -> Result<(), String> {
        let Ok(Some(captures)) = self.url_pattern.captures(value) else {
            return Err("URL is invalid".to_string());
        };
        let group = |index: usize| captures.get(index).map(|m| m.as_str().to_string());
        let scheme = group(2);
        let authority = group(4);
        let path = group(5).unwrap_or_default();
        let query = group(7);
        let fragment = group(9);
        drop(captures);

        if !self.is_valid_scheme(scheme.as_deref()) {
            return Err(format!(
                "URL contains an invalid protocol: {}",
                scheme.as_deref().unwrap_or("null")
            ));
        }

        if scheme.as_deref() == Some("file") {
            // file: allows an empty authority, but not a trailing ":".
            if authority
                .as_deref()
                .is_some_and(|a| !a.is_empty() && a.contains(':'))
            {
                return Err(format!(
                    "URL contains an invalid authority: {}",
                    authority.as_deref().unwrap_or("null")
                ));
            }
        } else if !self.is_valid_authority(authority.as_deref()) {
            return Err(format!(
                "URL contains an invalid authority: {}",
                authority.as_deref().unwrap_or("null")
            ));
        }

        if !self.is_valid_path(&path) {
            return Err(format!("URL contains an invalid path: {path}"));
        }
        if !Self::is_valid_query(query.as_deref()) {
            return Err(format!(
                "URL contains an invalid query: {}",
                query.as_deref().unwrap_or("null")
            ));
        }
        if !self.is_valid_fragment(fragment.as_deref()) {
            return Err(format!(
                "URL contains an invalid fragment: {}",
                fragment.as_deref().unwrap_or("null")
            ));
        }
        Ok(())
    }

    fn is_valid_scheme(&self, scheme: Option<&str>) -> bool {
        let Some(scheme) = scheme else {
            return false;
        };
        if !full_match(&self.scheme_pattern, scheme) {
            return false;
        }
        self.is_on(ALLOW_ALL_SCHEMES) || self.allowed_schemes.contains(&scheme.to_lowercase())
    }

    fn is_valid_authority(&self, authority: Option<&str>) -> bool {
        let Some(authority) = authority else {
            return false;
        };
        if let Some(validator) = &self.authority_validator
            && validator.is_valid(Some(authority))
        {
            return true;
        }
        let authority_ascii = unicode_to_ascii(authority);
        let Ok(Some(captures)) = self.authority_pattern.captures(&authority_ascii) else {
            return false;
        };
        let ipv6 = captures.get(1).map(|m| m.as_str().to_string());
        let host = captures
            .get(2)
            .map(|m| m.as_str().to_string())
            .unwrap_or_default();
        let extra = captures
            .get(4)
            .map(|m| m.as_str().to_string())
            .unwrap_or_default();
        drop(captures);

        if let Some(ipv6) = ipv6 {
            if !InetAddressValidator::instance().is_valid_inet6(&ipv6) {
                return false;
            }
        } else {
            let domain_validator = DomainValidator::instance(self.is_on(ALLOW_LOCAL_URLS));
            if !domain_validator.is_valid(&host)
                && !InetAddressValidator::instance().is_valid_inet4(&host)
            {
                return false;
            }
        }
        extra.trim().is_empty()
    }

    fn is_valid_path(&self, path: &str) -> bool {
        if !full_match(&self.path_pattern, path) {
            return false;
        }
        let normalized = normalize_path(path);
        if normalized.starts_with("/../") || normalized == "/.." {
            return false;
        }
        self.is_on(ALLOW_2_SLASHES) || count_token("//", path) == 0
    }

    /// `UrlValidator.isValidQuery`: a query that contains no line terminator.
    fn is_valid_query(query: Option<&str>) -> bool {
        match query {
            None => true,
            Some(query) => !query.contains(['\n', '\r', '\u{85}', '\u{2028}', '\u{2029}']),
        }
    }

    fn is_valid_fragment(&self, fragment: Option<&str>) -> bool {
        match fragment {
            None => true,
            Some(_) => self.is_off(NO_FRAGMENTS),
        }
    }
}

fn count_token(token: &str, target: &str) -> usize {
    let mut token_index = 0;
    let mut count = 0;
    while let Some(position) = target[token_index..].find(token) {
        token_index += position + 1;
        count += 1;
        if token_index >= target.len() {
            break;
        }
    }
    count
}

/// `java.net.URI.normalize()` for a path: "." segments are dropped, ".." pops the previous
/// segment only when it is not itself "..", empty segments are dropped, and a trailing
/// slash survives a final "." or "..".
fn normalize_path(path: &str) -> String {
    let absolute = path.starts_with('/');
    let mut append_slash = path.ends_with('/');
    let mut segments: Vec<&str> = Vec::new();
    for segment in path.split('/') {
        match segment {
            "" => {}
            "." => append_slash = true,
            ".." => match segments.last() {
                Some(&last) if last != ".." => {
                    segments.pop();
                    append_slash = true;
                }
                _ => {
                    segments.push("..");
                    append_slash = path.ends_with('/');
                }
            },
            other => {
                append_slash = false;
                segments.push(other);
            }
        }
    }
    let mut normalized = String::new();
    if absolute {
        normalized.push('/');
    }
    normalized.push_str(&segments.join("/"));
    if append_slash && !normalized.is_empty() && !normalized.ends_with('/') {
        normalized.push('/');
    }
    normalized
}

// ---------------------------------------------------------------------------------------
// EmailValidator
// ---------------------------------------------------------------------------------------

const EMAIL_REGEX: &str = r"^[ \t\n\x0B\f\r]*?(.+)@(.+?)[ \t\n\x0B\f\r]*$";
const EMAIL_IP_DOMAIN_REGEX: &str = r"^\[(.*)\]$";
const EMAIL_USER_REGEX: &str = concat!(
    r"^[ \t\n\x0B\f\r]*",
    r#"(((\\.)|[^\s\x00-\x1F\x7F()<>@,;:'\\"\.\[\]]|')+|("(\\"|[^"])*"))"#,
    r#"((\.(((\\.)|[^\s\x00-\x1F\x7F()<>@,;:'\\"\.\[\]]|')+|("(\\"|[^"])*"))))*$"#
);

/// `EmailValidator`: RFC 822-ish e-mail syntax with the domain checked by
/// `DomainValidator`.
pub struct EmailValidator {
    allow_local: bool,
    allow_tld: bool,
    email_pattern: Regex,
    ip_domain_pattern: Regex,
    user_pattern: Regex,
}

impl EmailValidator {
    pub fn new(allow_local: bool, allow_tld: bool) -> EmailValidator {
        EmailValidator {
            allow_local,
            allow_tld,
            email_pattern: full_pattern(EMAIL_REGEX),
            ip_domain_pattern: full_pattern(EMAIL_IP_DOMAIN_REGEX),
            user_pattern: full_pattern(EMAIL_USER_REGEX),
        }
    }

    /// The singleton used by `InternetTags`.
    pub fn instance() -> &'static EmailValidator {
        static INSTANCE: OnceLock<EmailValidator> = OnceLock::new();
        INSTANCE.get_or_init(|| EmailValidator::new(false, false))
    }

    /// `EmailValidator.isValid`; on failure the message is the Java `getErrorMessage()`.
    pub fn check(&self, email: &str) -> Result<(), String> {
        if email.ends_with('.') {
            return Err("E-mail address is invalid".to_string());
        }
        let Ok(Some(captures)) = self.email_pattern.captures(email) else {
            return Err("E-mail address is invalid".to_string());
        };
        let username = captures
            .get(1)
            .map(|m| m.as_str().to_string())
            .unwrap_or_default();
        let domain = captures
            .get(2)
            .map(|m| m.as_str().to_string())
            .unwrap_or_default();
        drop(captures);
        if !self.is_valid_user(&username) {
            return Err(format!(
                "E-mail address contains an invalid username: {username}"
            ));
        }
        if !self.is_valid_domain(&domain) {
            return Err(format!(
                "E-mail address contains an invalid domain: {domain}"
            ));
        }
        Ok(())
    }

    fn is_valid_user(&self, user: &str) -> bool {
        if user.len() > 64 {
            return false;
        }
        full_match(&self.user_pattern, user)
    }

    fn is_valid_domain(&self, domain: &str) -> bool {
        if let Ok(Some(captures)) = self.ip_domain_pattern.captures(domain) {
            let address = captures.get(1).map(|m| m.as_str()).unwrap_or("");
            return InetAddressValidator::instance().is_valid(address);
        }
        let domain_validator = DomainValidator::instance(self.allow_local);
        if self.allow_tld {
            domain_validator.is_valid(domain)
                || (!domain.starts_with('.') && domain_validator.is_valid_tld(domain))
        } else {
            domain_validator.is_valid(domain)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn punycode_matches_java_idn() {
        // Values from java.net.IDN.toASCII on the same labels.
        assert_eq!(
            idn_to_ascii("золотаяцепь.рф"),
            Ok("xn--80akeqobjv1b0d3a.xn--p1ai".to_string())
        );
        assert_eq!(
            idn_to_ascii("пример.испытание"),
            Ok("xn--e1afmkfd.xn--80akhbyknj4f".to_string())
        );
        assert_eq!(
            idn_to_ascii("münchen.de"),
            Ok("xn--mnchen-3ya.de".to_string())
        );
        assert_eq!(
            idn_to_ascii("www.example.com"),
            Ok("www.example.com".to_string())
        );
        assert_eq!(
            idn_to_ascii("золотаяцепь.рф."),
            Ok("xn--80akeqobjv1b0d3a.xn--p1ai.".to_string())
        );
        assert!(idn_to_ascii(".a").is_err());
        assert!(idn_to_ascii("a..b").is_err());
    }

    #[test]
    fn normalizes_paths_like_java_uri() {
        // Expected values recorded from java.net.URI.normalize().getPath().
        let cases = [
            ("/a/../b", "/b"),
            ("a/../b", "b"),
            ("/../a", "/../a"),
            ("/..", "/.."),
            ("..", ".."),
            ("/a/..", "/"),
            ("a/../../b", "../b"),
            ("/a/b/./c", "/a/b/c"),
            ("/a//b", "/a/b"),
            ("a/./", "a/"),
            ("a/.", "a/"),
            ("a/b/..", "a/"),
            ("a/../", ""),
            ("/a/../", "/"),
            ("/a/../../b", "/../b"),
            ("a/b/../../..", ".."),
            ("/a/b/../../c/.", "/c/"),
            ("a/../../", "../"),
            ("/a/../../", "/../"),
        ];
        for (input, expected) in cases {
            assert_eq!(normalize_path(input), expected, "[{input}]");
        }
    }
}
