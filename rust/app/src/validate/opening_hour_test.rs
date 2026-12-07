//! Port of `org.openstreetmap.josm.data.validation.tests.OpeningHourTest`: checks
//! `opening_hours`, `collection_times` and `service_times` values with the hand-ported
//! OpeningHoursParser ([`super::opening_hours`]).

use crate::osm::{DataSet, Tags};
use crate::validate::opening_hours::{self, Locale};
use crate::validate::{Fix, Prim, Severity, TestError};

const TEST_NAME: &str = "Opening hours syntax";
const KEYS_TO_CHECK: [&str; 3] = ["opening_hours", "collection_times", "service_times"];

pub fn run(ds: &DataSet) -> Vec<TestError> {
    let mut errors = Vec::new();
    for node in &ds.nodes {
        add_errors_for_primitive(Prim::Node(node.id), &node.tags, &mut errors);
    }
    for way in &ds.ways {
        add_errors_for_primitive(Prim::Way(way.id), &way.tags, &mut errors);
    }
    for relation in &ds.relations {
        add_errors_for_primitive(Prim::Relation(relation.id), &relation.tags, &mut errors);
    }
    errors
}

/// `OpeningHourTest.addErrorsForPrimitive`.
fn add_errors_for_primitive(primitive: Prim, tags: &Tags, errors: &mut Vec<TestError>) {
    if !crate::validate::is_tagged(tags) {
        return;
    }
    for key in KEYS_TO_CHECK {
        errors.extend(check_opening_hour_syntax(
            Some(key),
            tags.get(key),
            Some(primitive),
            Locale::En,
        ));
    }
    // COVID-19 values have their own key with a few allowed free-form values.
    let covid_key = "opening_hours:covid19";
    if let Some(value) = tags.get(covid_key)
        && !matches!(value, "same" | "restricted" | "open" | "off")
    {
        errors.extend(check_opening_hour_syntax(
            Some(covid_key),
            Some(value),
            Some(primitive),
            Locale::En,
        ));
    }
}

/// `OpeningHourTest.checkOpeningHourSyntax(key, value, p, locale)`.
pub fn check_opening_hour_syntax(
    key: Option<&str>,
    value: Option<&str>,
    primitive: Option<Prim>,
    locale: Locale,
) -> Vec<TestError> {
    let Some(value) = value.filter(|value| !value.is_empty()) else {
        return Vec::new();
    };
    match opening_hours::parse(value, false, false) {
        Ok(rules) => {
            let pretty = opening_hours::rules_to_opening_hours_string(&rules);
            if pretty != value {
                // Parse again in strict mode for a detailed message.
                if let Err(exceptions) = opening_hours::parse(value, true, false) {
                    return vec![create_test_error(
                        Severity::Warning,
                        &join_messages(&exceptions, locale),
                        key,
                        value,
                        Some(&pretty),
                        primitive,
                    )];
                }
            }
            if pretty == value {
                return Vec::new();
            }
            let message = format!("{} value can be prettified", key.unwrap_or("null"));
            return vec![create_test_error(
                Severity::Other,
                &message,
                key,
                value,
                Some(&pretty),
                primitive,
            )];
        }
        Err(exceptions) => {
            return vec![create_test_error(
                Severity::Warning,
                &join_messages(&exceptions, locale),
                key,
                value,
                None,
                primitive,
            )];
        }
    }
    #[allow(unreachable_code)]
    let pretty = String::new();
    if pretty == value {
        return Vec::new();
    }
    let message = format!("{} value can be prettified", key.unwrap_or("null"));
    vec![create_test_error(
        Severity::Other,
        &message,
        key,
        value,
        Some(&pretty),
        primitive,
    )]
}

fn join_messages(exceptions: &[opening_hours::OhError], locale: Locale) -> String {
    let mut seen: Vec<String> = Vec::new();
    for exception in exceptions {
        let message = exception.message(locale);
        if !seen.contains(&message) {
            seen.push(message);
        }
    }
    seen.join("; ")
}

/// `OpeningHourTest.createTestError`.
fn create_test_error(
    severity: Severity,
    message: &str,
    key: Option<&str>,
    value: &str,
    prettified: Option<&str>,
    primitive: Option<Prim>,
) -> TestError {
    let mut error = TestError {
        message: "Opening hours syntax".to_string(),
        description: Some(message.to_string()),
        code: 2901,
        fixable: false,
        fix: None,
        severity,
        test: TEST_NAME,
        primitives: primitive.into_iter().collect(),
        highlighted: Vec::new(),
        highlighted_segments: Vec::new(),
    };
    if let (Some(primitive), Some(prettified)) = (primitive, prettified)
        && prettified != value
    {
        error.fixable = true;
        error.fix = Some(Fix::ChangeProperty {
            key: key.unwrap_or("").to_string(),
            value: prettified.to_string(),
        });
        let _ = primitive;
    }
    error
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::validate::presets::PresetIndex;

    fn check(key: &str, value: &str) -> Vec<TestError> {
        check_opening_hour_syntax(Some(key), Some(value), Some(Prim::Node(1)), Locale::En)
    }

    fn check_locale(key: &str, value: &str, locale: Locale) -> Vec<TestError> {
        check_opening_hour_syntax(Some(key), Some(value), Some(Prim::Node(1)), locale)
    }

    fn assert_fix(value: &str, error: &TestError) {
        assert!(error.fixable, "fix is fixable");
        match &error.fix {
            Some(Fix::ChangeProperty { value: fixed, .. }) => assert_eq!(fixed, value),
            other => panic!("fix is ChangeProperty: {other:?}"),
        }
    }

    #[test]
    fn syntax_1() {
        let key = "opening_hours";
        assert!(check(key, "24/7").is_empty());
        assert!(check(key, "Mo-Fr 08:30-20:00").is_empty());
        assert!(check(key, "Mo-Fr sunrise-sunset").is_empty());
        assert!(check(key, "09:00-21:00").is_empty());
        assert!(
            check(
                key,
                "Su-Th sunset-24:00,04:00-sunrise; Fr-Sa sunset-sunrise"
            )
            .is_empty()
        );
        assert!(check(key, "PH Su 10:00-12:00").is_empty());
        assert!(check(key, "SH Mo-Fr 09:33-15:35").is_empty());
    }

    #[test]
    fn i18n() {
        let key = "opening_hours";
        let errors = check_locale(key, ".", Locale::De);
        assert_eq!(
            errors[0].description.as_deref(),
            Some("Vorgefunden wurde:  \".\" \". \" in Zeile 0, Spalte 0\nErwartet wurde: <EOF>")
        );
        let errors = check_locale(key, ".", Locale::En);
        assert_eq!(
            errors[0].description.as_deref(),
            Some("Encountered:  \".\" \". \" at line 0, column 0\nWas expecting: <EOF>")
        );
        let errors = check_locale(key, "Mon-Thu 12-18", Locale::De);
        assert_eq!(
            errors[0].description.as_deref(),
            Some(
                "Wochentag mit 3 Buchstaben in Zeile 1, Spalte 4; Wochentag mit 3 Buchstaben in Zeile 1, Spalte 9; Stunden ohne Minuten"
            )
        );
        let errors = check_locale(key, "Mon-Thu 12-18", Locale::En);
        assert_eq!(
            errors[0].description.as_deref(),
            Some(
                "Three character weekday at line 1, column 4; Three character weekday at line 1, column 9; Hours without minutes"
            )
        );
    }

    #[test]
    fn syntax_2() {
        let errors = check("opening_hours", "Mo-Tue");
        assert_eq!(errors.len(), 1);
        assert_fix("Mo-Tu", &errors[0]);
        assert_eq!(
            errors[0].description.as_deref(),
            Some("Three character weekday at line 1, column 6")
        );
        assert_eq!(errors[0].severity, Severity::Warning);
    }

    #[test]
    fn syntax_3() {
        let errors = check("opening_hours", "Sa-Su 10.00-20.00");
        assert_eq!(errors.len(), 1);
        assert_fix("Sa-Su 10:00-20:00", &errors[0]);
        assert_eq!(
            errors[0].description.as_deref(),
            Some("Invalid minutes at line 1, column 12; Invalid minutes at line 1, column 17")
        );
        assert_eq!(errors[0].severity, Severity::Warning);
    }

    #[test]
    fn syntax_4() {
        assert!(check_opening_hour_syntax(None, None, Some(Prim::Node(1)), Locale::En).is_empty());
        assert!(
            check_opening_hour_syntax(None, Some(""), Some(Prim::Node(1)), Locale::En).is_empty()
        );
        let errors = check("opening_hours", " ");
        assert_eq!(
            errors[0].description.as_deref(),
            Some("opening_hours value can be prettified")
        );
        let errors = check_opening_hour_syntax(None, Some(" "), Some(Prim::Node(1)), Locale::En);
        assert_eq!(
            errors[0].description.as_deref(),
            Some("null value can be prettified")
        );
    }

    #[test]
    fn syntax_5() {
        let errors = check("opening_hours", "badtext");
        assert_eq!(errors.len(), 1);
        assert_eq!(
            errors[0].description.as_deref().map(str::trim),
            Some(
                "Encountered:  <UNEXPECTED_CHAR> \"b \" at line 0, column 0\nWas expecting: <EOF>"
            )
        );
        let errors = check("opening_hours", "5.00 p.m-11.00 p.m");
        assert_eq!(errors.len(), 1);
        assert_eq!(
            errors[0].description.as_deref(),
            Some("Invalid minutes at line 1, column 6; Invalid minutes at line 1, column 16")
        );
    }

    #[test]
    fn syntax_6() {
        assert!(
            check(
                "opening_hours",
                "PH open \"always open on public holidays\""
            )
            .is_empty()
        );
    }

    #[test]
    fn syntax_7() {
        let errors = check("opening_hours", "9:00-18:00");
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].severity, Severity::Other);
        assert_fix("09:00-18:00", &errors[0]);
    }

    #[test]
    fn ticket_9367() {
        let errors = check("opening_hours", "Mo,Tu 04-17");
        assert_eq!(errors[0].severity, Severity::Warning);
        assert_eq!(
            errors[0].description.as_deref(),
            Some("Hours without minutes")
        );
    }

    #[test]
    fn service_times_1() {
        let key = "service_times";
        assert!(check(key, "Su 10:00").is_empty());
        assert!(!check(key, "automatic").is_empty());
        assert!(check(key, "Mo-Sa 09:00-18:00").is_empty());
        assert!(check(key, "Su 09:30; We 19:30").is_empty());
        let errors = check(key, "Mo-Fr 0:00-0:30,4:00-00:30; Sa,Su,PH 0:00-24:00");
        assert_eq!(errors.len(), 1);
        assert_fix(
            "Mo-Fr 00:00-00:30,04:00-00:30; Sa,Su,PH 00:00-24:00",
            &errors[0],
        );
    }

    #[test]
    fn collection_times_1() {
        let key = "collection_times";
        assert!(check(key, "Mo-Sa 09:00").is_empty());
        assert!(!check(key, "fixme").is_empty());
        assert!(!check(key, "daily").is_empty());
        assert!(check(key, "Mo-Fr 13:30,17:45,19:00; Sa 15:00; Su 11:00").is_empty());
        let errors = check(key, "Mo-Fr 13:30, 17:45, 19:00; Sa 15:00; Su 11:00");
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].severity, Severity::Other);
        assert_fix("Mo-Fr 13:30,17:45,19:00; Sa 15:00; Su 11:00", &errors[0]);
    }

    #[test]
    fn ticket_17932() {
        assert!(check("opening_hours", "SH off").is_empty());
    }

    #[test]
    fn preset_values() {
        let index = PresetIndex::from_xml(include_str!("../../resources/data/defaultpresets.xml"));
        let mut checked = 0;
        for key in ["opening_hours", "service_times", "collection_times"] {
            let Some(values) = index.preset_values(key) else {
                continue;
            };
            for value in values {
                let errors = check(key, value);
                if !errors.is_empty()
                    && errors[0]
                        .description
                        .as_deref()
                        .is_some_and(|message| message.starts_with("Holiday after weekday"))
                {
                    continue;
                }
                assert!(errors.is_empty(), "{key}={value} is valid: {errors:?}");
                checked += 1;
            }
        }
        assert!(checked > 0, "no preset values found");
    }
}
