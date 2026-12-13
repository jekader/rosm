//! Port of `org.openstreetmap.josm.data.validation.tests.InternetTags`: checks URL and
//! e-mail tags with the validators in [`super::routines`].

use crate::osm::{DataSet, Tags};
use crate::validate::routines::{EmailValidator, UrlValidator};
use crate::validate::{Fix, Prim, Severity, TestError};

const TEST_NAME: &str = "Internet tags";

/// Error code for an invalid URL.
pub const INVALID_URL: i32 = 3301;
/// Error code for an invalid e-mail.
pub const INVALID_EMAIL: i32 = 3302;

/// Keys subject to URL validation.
const URL_KEYS: &[&str] = &[
    "url",
    "source:url",
    "website",
    "contact:website",
    "heritage:website",
    "source:website",
];

/// Keys subject to e-mail validation.
const EMAIL_KEYS: &[&str] = &["email", "contact:email"];

/// A URL or e-mail validator with the last error message, like `AbstractValidator` keeps it.
pub struct TagValidator {
    kind: ValidatorKind,
    error_message: Option<String>,
}

enum ValidatorKind {
    Url(&'static UrlValidator),
    Email(&'static EmailValidator),
}

impl TagValidator {
    pub fn url() -> TagValidator {
        TagValidator {
            kind: ValidatorKind::Url(UrlValidator::instance()),
            error_message: None,
        }
    }

    pub fn email() -> TagValidator {
        TagValidator {
            kind: ValidatorKind::Email(EmailValidator::instance()),
            error_message: None,
        }
    }

    pub fn is_valid(&mut self, value: &str) -> bool {
        let result = match &self.kind {
            ValidatorKind::Url(validator) => validator.check(value),
            ValidatorKind::Email(validator) => validator.check(value),
        };
        match result {
            Ok(()) => true,
            Err(message) => {
                self.error_message = Some(message);
                false
            }
        }
    }

    pub fn error_message(&self) -> Option<&str> {
        self.error_message.as_deref()
    }

    pub fn validator_name(&self) -> &'static str {
        match self.kind {
            ValidatorKind::Url(_) => "URL validator",
            ValidatorKind::Email(_) => "Email validator",
        }
    }

    pub fn is_email(&self) -> bool {
        matches!(self.kind, ValidatorKind::Email(_))
    }
}

pub fn run(ds: &DataSet) -> Vec<TestError> {
    let mut errors = Vec::new();
    for node in &ds.nodes {
        check_primitive(Prim::Node(node.id), &node.tags, &mut errors);
    }
    for way in &ds.ways {
        check_primitive(Prim::Way(way.id), &way.tags, &mut errors);
    }
    for relation in &ds.relations {
        check_primitive(Prim::Relation(relation.id), &relation.tags, &mut errors);
    }
    errors
}

/// `InternetTags.check(OsmPrimitive)`: visit every tag, URL first and e-mail only when the
/// URL test did not fail.
fn check_primitive(primitive: Prim, tags: &Tags, errors: &mut Vec<TestError>) {
    let mut url_validator = TagValidator::url();
    let mut email_validator = TagValidator::email();
    for (key, _) in tags.iter() {
        if !do_test(
            primitive,
            tags,
            key,
            URL_KEYS,
            &mut url_validator,
            INVALID_URL,
            errors,
        ) {
            do_test(
                primitive,
                tags,
                key,
                EMAIL_KEYS,
                &mut email_validator,
                INVALID_EMAIL,
                errors,
            );
        }
    }
}

fn do_test(
    primitive: Prim,
    tags: &Tags,
    key: &str,
    keys: &[&str],
    validator: &mut TagValidator,
    code: i32,
    errors: &mut Vec<TestError>,
) -> bool {
    if !keys.contains(&key) {
        return false;
    }
    let new_errors = validate_tag(primitive, tags, key, validator, code);
    let failed = !new_errors.is_empty();
    errors.extend(new_errors);
    failed
}

/// `InternetTags.validateTag(OsmPrimitive, String, AbstractValidator, int)`.
pub fn validate_tag(
    primitive: Prim,
    tags: &Tags,
    key: &str,
    validator: &mut TagValidator,
    code: i32,
) -> Vec<TestError> {
    do_validate_tag(primitive, tags, key, None, validator, code)
}

fn do_validate_tag(
    primitive: Prim,
    tags: &Tags,
    key: &str,
    value: Option<&str>,
    validator: &mut TagValidator,
    code: i32,
) -> Vec<TestError> {
    let mut errors = Vec::new();
    let values = value
        .map(str::to_string)
        .unwrap_or_else(|| tags.get(key).unwrap_or("").to_string());
    for value in values.split(';') {
        if !validator.is_valid(value) {
            let mut message = validator.error_message().unwrap_or("").to_string();
            let mut fix = None;
            if message == "URL contains an invalid protocol: null" {
                // Special treatment to allow URLs without protocol.
                let proto = if validator.is_email() {
                    "mailto://"
                } else {
                    "http://"
                };
                return do_validate_tag(
                    primitive,
                    tags,
                    key,
                    Some(&format!("{proto}{value}")),
                    validator,
                    code,
                );
            } else if message == "URL contains an invalid authority: null"
                && value.contains('\\')
                && validator.is_valid(&value.replace('\\', "/"))
            {
                // Special treatment to autofix URLs with backslashes.
                message = "URL contains backslashes instead of slashes".to_string();
                fix = Some(Fix::ChangeProperty {
                    key: key.to_string(),
                    value: value.replace('\\', "/"),
                });
            }
            errors.push(TestError {
                message: validator.validator_name().to_string(),
                description: Some(format!("'{key}': {message}")),
                code,
                fixable: fix.is_some(),
                fix,
                severity: Severity::Warning,
                test: TEST_NAME,
                primitives: vec![primitive],
                highlighted: Vec::new(),
                highlighted_segments: Vec::new(),
            });
        }
    }
    errors
}

// The tester class hash is what `TestError.getUniqueCode()` uses when no explicit code is
// given; InternetTags always passes one.

#[cfg(test)]
mod tests {
    use super::*;

    fn node_with(key: &str, value: &str) -> Tags {
        let mut tags = Tags::new();
        tags.put(key, value);
        tags
    }

    fn test_key(
        key: &str,
        value: &str,
        valid: bool,
        validator: &mut TagValidator,
        code: i32,
    ) -> Vec<TestError> {
        let tags = node_with(key, value);
        let errors = validate_tag(Prim::Node(1), &tags, key, validator, code);
        if valid {
            assert!(errors.is_empty(), "{key}={value}: {errors:?}");
        } else {
            assert!(!errors.is_empty(), "{key}={value} should be invalid");
        }
        errors
    }

    fn test_url(key: &str, value: &str, valid: bool) -> Vec<TestError> {
        test_key(key, value, valid, &mut TagValidator::url(), INVALID_URL)
    }

    fn test_email(key: &str, value: &str, valid: bool) -> Vec<TestError> {
        test_key(key, value, valid, &mut TagValidator::email(), INVALID_EMAIL)
    }

    #[test]
    fn valid_urls() {
        test_url("url", "www.domain.com", true); // no protocol
        test_url("url", "http://josm.openstreetmap.de", true); // simple HTTP
        test_url("url", "http://josm.openstreetmap.de/", true); // HTTP + slash
        test_url("website", "https://www.openstreetmap.org", true); // HTTPS
        test_url("heritage:website", "http://www.unesco.org", true); // key with :
        test_url("website", "http://www.nu-lounge.today", true); // new TLD
        test_url("website", "http://xn--80akeqobjv1b0d3a.xn--p1ai", true); // IDN ASCII
        test_url("website", "http://xn--80akeqobjv1b0d3a.xn--p1ai/", true); // IDN ASCII + slash
        test_url("website", "http://золотаяцепь.рф", true); // IDN Unicode
        test_url("website", "http://золотаяцепь.рф/", true); // IDN Unicode + slash
        test_url("website", "http://www.dasideenreich.online", true); // new TLD
        test_url(
            "url",
            "http://www.domain-a.com;https://www.domain-b.com",
            true,
        ); // multiple
    }

    #[test]
    fn invalid_urls() {
        test_url("url", "something://www.domain.com", false); // invalid protocol
        test_url("url", "http://www.domain.invalidtld", false); // invalid TLD
    }

    #[test]
    fn valid_emails() {
        test_email("email", "contact@www.domain.com", true);
        test_email("contact:email", "john.doe@other-domain.org", true);
    }

    #[test]
    fn invalid_emails() {
        test_email("email", "contact at www.domain.com", false); // no @
        test_email("contact:email", "john.doe@other-domain.invalidtld", false); // invalid TLD
    }

    #[test]
    fn invalid_slashes() {
        let errors = test_url("website", "http:\\\\www.sjoekurs.no", false);
        let error = &errors[0];
        assert_eq!(
            error.description.as_deref(),
            Some("'website': URL contains backslashes instead of slashes")
        );
        assert!(error.fixable);
        assert_eq!(
            error.fix,
            Some(Fix::ChangeProperty {
                key: "website".to_string(),
                value: "http://www.sjoekurs.no".to_string(),
            })
        );
    }
}
