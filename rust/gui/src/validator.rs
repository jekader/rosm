//! The validator window state and the run/select operations.
//!
//! The checks themselves are in `rosm_core::validation`; this module keeps the
//! result list and turns a clicked error into a selection.

use std::collections::{BTreeMap, BTreeSet};

use rosm_core::validation::{Primitive as ValidationPrimitive, Severity, ValidationError};

use crate::app::RosmApp;
use crate::osm::PrimitiveRef;

/// Every check the validator can run, in JOSM test-name order. The list drives
/// the Preferences → Validator toggles; a check discovered in a result but not
/// listed here is still shown by the dialog.
pub const VALIDATOR_TESTS: &[&str] = &[
    "Addresses",
    "Almost right angle buildings",
    "Barriers and entrances",
    "Coastlines",
    "Conditional Keys",
    "Connectivity Relations",
    "Crossing boundaries",
    "Crossing ways",
    "Cycle detector",
    "Direction nodes",
    "Duplicated nodes",
    "Duplicated relations",
    "Duplicated way nodes",
    "Duplicated ways",
    rosm_core::plugin::FIXME_TEST,
    "Highways",
    "Internet tags",
    "Lane tags",
    "Long segments",
    "Missing name:* translation",
    "Multipolygon",
    "Opening hours syntax",
    "Overlapping ways",
    "Power lines",
    "Public Transport Route",
    "Relation checker",
    "Self crossing ways",
    "Self-intersecting ways",
    "Sharp angles",
    "Similarly named ways",
    "Tag checker",
    "Tag checker (MapCSS based)",
    "Turn restrictions",
    "Unclosed Ways",
    "Unconnected highways",
    "Untagged and unconnected nodes",
    "Untagged, empty and one node ways",
    "Way connected to Area",
    "Wrongly Ordered Ways",
];

/// The severity a persisted key names (`error`, `warning`, `other`).
pub fn severity_from_key(key: &str) -> Option<Severity> {
    match key.trim().to_lowercase().as_str() {
        "error" => Some(Severity::Error),
        "warning" => Some(Severity::Warning),
        "other" | "info" => Some(Severity::Other),
        _ => None,
    }
}

pub fn severity_key(severity: Severity) -> &'static str {
    match severity {
        Severity::Error => "error",
        Severity::Warning => "warning",
        Severity::Other => "other",
    }
}

/// The validator panel: the last results and the highlighted row.
#[derive(Default)]
pub struct ValidatorState {
    pub open: bool,
    pub errors: Vec<ValidationError>,
    pub selected: Option<usize>,
    /// Tests switched off in Preferences → Validator. They are filtered out
    /// of every run, like JOSM's per-test enable flags.
    pub disabled_tests: BTreeSet<String>,
    /// Per-test severity overrides (`None` in the map keeps the check's own
    /// error/warning level).
    pub severity_overrides: BTreeMap<String, Severity>,
    /// Tag-checker stylesheets switched off in Preferences → Validator.
    pub disabled_checker_styles: BTreeSet<String>,
    /// Validator errors the user chose to ignore, keyed by
    /// [`ignored_key`]. The window and every later run leave them out.
    pub ignored: BTreeSet<String>,
    /// Whether the ValidatorListManagementDialog is open.
    pub management_open: bool,
}

/// The stable key of one validator error on the ignore list.
pub fn ignored_key(error: &ValidationError) -> String {
    let primitive = error
        .primitives
        .first()
        .map(|primitive| match primitive {
            ValidationPrimitive::Node(id) => format!("node {id}"),
            ValidationPrimitive::Way(id) => format!("way {id}"),
            ValidationPrimitive::Relation(id) => format!("relation {id}"),
        })
        .unwrap_or_else(|| "-".to_owned());
    format!("{} | {} | {}", error.test, primitive, error.summary())
}

impl ValidatorState {
    /// The severity a test reports with, after the user's override.
    pub fn severity_override(&self, test: &str) -> Option<Severity> {
        self.severity_overrides.get(test).copied()
    }

    pub fn set_severity_override(&mut self, test: &str, severity: Option<Severity>) {
        match severity {
            Some(severity) => {
                self.severity_overrides.insert(test.to_owned(), severity);
            }
            None => {
                self.severity_overrides.remove(test);
            }
        }
    }

    pub fn error_ignored(&self, error: &ValidationError) -> bool {
        self.ignored.contains(&ignored_key(error))
    }

    pub fn ignore_error(&mut self, error: &ValidationError) {
        self.ignored.insert(ignored_key(error));
    }

    pub fn unignore(&mut self, key: &str) {
        self.ignored.remove(key);
    }

    pub fn checker_style_enabled(&self, id: &str) -> bool {
        !self.disabled_checker_styles.contains(id)
    }

    pub fn set_checker_style_enabled(&mut self, id: &str, enabled: bool) {
        if enabled {
            self.disabled_checker_styles.remove(id);
        } else {
            self.disabled_checker_styles.insert(id.to_owned());
        }
    }
    pub fn test_enabled(&self, test: &str) -> bool {
        !self.disabled_tests.contains(test)
    }

    pub fn set_test_enabled(&mut self, test: &str, enabled: bool) {
        if enabled {
            self.disabled_tests.remove(test);
        } else {
            self.disabled_tests.insert(test.to_owned());
        }
    }

    /// The tests shown by the preferences list: the built-in list plus any
    /// test name that appeared in the last run.
    pub fn test_names(&self) -> Vec<String> {
        let mut names: Vec<String> = VALIDATOR_TESTS.iter().map(|name| (*name).to_owned()).collect();
        for error in &self.errors {
            if !names.iter().any(|name| name == error.test) {
                names.push(error.test.to_owned());
            }
        }
        names.sort();
        names
    }

    pub fn error_count(&self) -> usize {
        self.errors
            .iter()
            .filter(|error| error.severity == rosm_core::validation::Severity::Error)
            .count()
    }

    pub fn warning_count(&self) -> usize {
        self.errors.len() - self.error_count()
    }
}

impl RosmApp {
    /// Opens the validator window and runs the checks on the current data.
    pub fn open_validator(&mut self) {
        self.validator.open = true;
        self.run_validator();
    }

    /// Opens the ignored-error/rule manager, JOSM's
    /// `ValidatorListManagementDialog`.
    pub fn open_validator_management(&mut self) {
        self.validator.management_open = true;
        self.shell.set_status(self.shell.t("Validator rules and the ignore list"));
    }

    /// Adds the error at `index` to the ignore list and re-runs the checks.
    pub fn ignore_validation_error(&mut self, index: usize) {
        let Some(error) = self.validator.errors.get(index).cloned() else {
            return;
        };
        let key = ignored_key(&error);
        self.validator.ignore_error(&error);
        self.validator.open = true;
        self.run_validator();
        if self.validator.ignored.contains(&key) {
            self.shell.set_status(self.shell.tf("Ignored: {0}", &[&error.summary()]));
        }
        if let Err(error) = self.persist_settings() {
            eprintln!("warning: could not save the validator ignore list: {error}");
        }
    }

    /// Removes one ignore key and runs the checks again.
    pub fn unignore_validation_error(&mut self, key: &str) {
        self.validator.unignore(key);
        self.run_validator();
        if let Err(error) = self.persist_settings() {
            eprintln!("warning: could not save the validator ignore list: {error}");
        }
    }

    pub fn clear_ignored_validation_errors(&mut self) {
        self.validator.ignored.clear();
        self.run_validator();
        if let Err(error) = self.persist_settings() {
            eprintln!("warning: could not save the validator ignore list: {error}");
        }
    }

    /// Applies a per-test enable change: re-runs an open validator window and
    /// writes the choice to the config file.
    pub fn persist_validator_preferences(&mut self) {
        if self.validator.open {
            self.run_validator();
        }
        if let Err(error) = self.persist_settings() {
            eprintln!("warning: could not save the validator preferences: {error}");
        }
    }

    /// Runs every validator check over the editor's data.
    pub fn run_validator(&mut self) {
        let start = std::time::Instant::now();
        let timing = std::env::var_os("ROSM_VALIDATOR_TIMING").is_some();
        let core_start = std::time::Instant::now();
        let mut errors = rosm_core::validation::validate(&self.editor.data);
        let core_elapsed = core_start.elapsed();
        let preset_start = std::time::Instant::now();
        errors.extend(crate::tag_checker::run(&self.editor.data));
        let preset_elapsed = preset_start.elapsed();
        let mapcss_start = std::time::Instant::now();
        errors.extend(crate::mapcss::checker::run_with(
            &self.editor.data,
            &self.validator.disabled_checker_styles,
        ));
        let mapcss_elapsed = mapcss_start.elapsed();
        let plugin_start = std::time::Instant::now();
        errors.extend(self.plugins.validate(&self.editor.data));
        if timing {
            eprintln!(
                "validator core {:.1} ms, preset {:.1} ms, mapcss {:.1} ms, plugins {:.1} ms",
                core_elapsed.as_secs_f64() * 1000.0,
                preset_elapsed.as_secs_f64() * 1000.0,
                mapcss_elapsed.as_secs_f64() * 1000.0,
                plugin_start.elapsed().as_secs_f64() * 1000.0,
            );
        }
        errors.retain(|error| {
            self.validator.test_enabled(&error.test) && !self.validator.error_ignored(error)
        });
        for error in &mut errors {
            if let Some(severity) = self.validator.severity_override(&error.test) {
                error.severity = severity;
            }
        }
        self.validator.errors = errors;
        self.validator.selected = None;
        let elapsed = start.elapsed().as_secs_f64() * 1000.0;
        let elapsed = format!("{elapsed:.0}");
        self.shell.set_status(self.shell.tf(
            "Validator: {0} error(s), {1} warning(s) in {2} ms",
            &[
                &self.validator.error_count(),
                &self.validator.warning_count(),
                &elapsed,
            ],
        ));
    }

    /// Selects the primitive of one validator row in the editor.
    pub fn select_validation_error(&mut self, index: usize) {
        let Some(error) = self.validator.errors.get(index).cloned() else {
            return;
        };
        self.validator.selected = Some(index);
        let Some(primitive) = error.primitives.first() else {
            return;
        };
        let primitive = match primitive {
            ValidationPrimitive::Node(id) => PrimitiveRef::Node(*id),
            ValidationPrimitive::Way(id) => PrimitiveRef::Way(*id),
            ValidationPrimitive::Relation(id) => PrimitiveRef::Relation(*id),
        };
        if !self.select_primitive(primitive) {
            self.shell.set_status(self.shell.tf("{0} is no longer in the data", &[&primitive.label()]));
        }
    }

    /// Applies the first automatic fix of one validator row as one undoable
    /// command, then validates again.
    pub fn fix_validation_error(&mut self, index: usize) {
        let Some(error) = self.validator.errors.get(index).cloned() else {
            return;
        };
        let Some(fix) = error.fixes.first().cloned() else {
            return;
        };
        match self.editor.apply_validation_fix(&fix) {
            Ok(()) => {
                self.invalidate_caches();
                self.run_validator();
                self.shell.set_status(self.shell.tf("Validator: {0}", &[&fix.label()]));
            }
            Err(error) => self.shell.set_status(self.shell.tf("Validator fix failed: {0}", &[&error])),
        }
    }

    /// Applies every automatic fix, one undoable command each, and validates
    /// again. Failing fixes (their primitive was already changed) are skipped.
    pub fn fix_all_validation_errors(&mut self) {
        let fixes: Vec<rosm_core::validation::Fix> = self
            .validator
            .errors
            .iter()
            .filter_map(|error| error.fixes.first().cloned())
            .collect();
        let mut applied = 0;
        let mut failed = 0;
        for fix in fixes {
            match self.editor.apply_validation_fix(&fix) {
                Ok(()) => applied += 1,
                Err(_) => failed += 1,
            }
        }
        self.invalidate_caches();
        self.run_validator();
        let skipped = if failed > 0 {
            self.shell.tf(", {0} skipped", &[&failed])
        } else {
            String::new()
        };
        self.shell.set_status(self.shell.tf(
            "Validator: {0} fix(es) applied{1}",
            &[&applied, &skipped],
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app() -> RosmApp {
        RosmApp::new(rosm_core::xml::parse_str(
            "<osm version='0.6'>\
               <node id='1' lat='1' lon='1'/>\
               <node id='2' lat='2' lon='2'/>\
               <node id='3' lat='3' lon='3'/>\
               <way id='10'><nd ref='1'/><nd ref='2'/><nd ref='3'/>\
                 <tag k='building' v='yes'/></way>\
             </osm>",
        ))
    }

    #[test]
    fn running_the_validator_fills_the_list() {
        let mut app = app();
        app.open_validator();
        assert!(app.validator.open);
        assert!(
            app.validator
                .errors
                .iter()
                .any(|error| error.test == "Unclosed Ways")
        );
        assert!(app.shell.status.starts_with("Validator:"));
    }

    #[test]
    fn disabling_a_test_removes_it_from_the_run() {
        let mut app = app();
        assert!(app.validator.test_enabled("Unclosed Ways"));
        app.validator.set_test_enabled("Unclosed Ways", false);
        app.open_validator();
        assert!(
            app.validator
                .errors
                .iter()
                .all(|error| error.test != "Unclosed Ways")
        );
        app.validator.set_test_enabled("Unclosed Ways", true);
        app.run_validator();
        assert!(
            app.validator
                .errors
                .iter()
                .any(|error| error.test == "Unclosed Ways")
        );
        assert!(app.validator.test_names().iter().any(|name| name == "Multipolygon"));
    }

    #[test]
    fn a_severity_override_changes_every_error_of_that_test() {
        let mut app = app();
        app.validator.set_severity_override(
            "Unclosed Ways",
            Some(rosm_core::validation::Severity::Warning),
        );
        app.open_validator();
        assert!(
            app.validator
                .errors
                .iter()
                .filter(|error| error.test == "Unclosed Ways")
                .all(|error| error.severity == rosm_core::validation::Severity::Warning)
        );
        assert!(app.validator.warning_count() >= 1);
        app.validator.set_severity_override("Unclosed Ways", None);
        app.run_validator();
        assert!(
            app.validator
                .errors
                .iter()
                .filter(|error| error.test == "Unclosed Ways")
                .all(|error| error.severity == rosm_core::validation::Severity::Error)
        );
    }

    #[test]
    fn disabling_the_tag_checker_test_hides_its_errors() {
        let mut app = app();
        app.validator.set_test_enabled("Tag checker", false);
        app.open_validator();
        assert!(
            app.validator
                .errors
                .iter()
                .all(|error| error.test != "Tag checker")
        );
    }

    #[test]
    fn ignoring_an_error_hides_it_and_removing_it_brings_it_back() {
        let mut app = app();
        app.open_validator();
        let index = app
            .validator
            .errors
            .iter()
            .position(|error| error.test == "Unclosed Ways")
            .unwrap();
        let key = ignored_key(&app.validator.errors[index]);
        app.ignore_validation_error(index);
        assert!(app.validator.ignored.contains(&key));
        assert!(
            app.validator
                .errors
                .iter()
                .all(|error| ignored_key(error) != key)
        );
        app.open_validator_management();
        assert!(app.validator.management_open);
        app.unignore_validation_error(&key);
        assert!(!app.validator.ignored.contains(&key));
        assert!(
            app.validator
                .errors
                .iter()
                .any(|error| ignored_key(error) == key)
        );
        app.ignore_validation_error(0);
        assert!(!app.validator.ignored.is_empty());
        app.clear_ignored_validation_errors();
        assert!(app.validator.ignored.is_empty());
    }

    #[test]
    fn clicking_an_error_selects_its_primitive() {
        let mut app = app();
        app.open_validator();
        let index = app
            .validator
            .errors
            .iter()
            .position(|error| error.test == "Unclosed Ways")
            .unwrap();
        app.select_validation_error(index);
        assert_eq!(app.validator.selected, Some(index));
        assert_eq!(app.shell.selection.single(), Some(PrimitiveRef::Way(10)));
    }

    #[test]
    fn fixing_an_error_runs_one_undoable_command() {
        let mut app = app();
        app.open_validator();
        let index = app
            .validator
            .errors
            .iter()
            .position(|error| error.test == "Unclosed Ways")
            .unwrap();
        app.fix_validation_error(index);
        assert!(
            !app.validator
                .errors
                .iter()
                .any(|error| error.test == "Unclosed Ways")
        );
        assert!(app.data().way(10).unwrap().is_closed());
        assert!(app.editor.undo());
        assert!(!app.data().way(10).unwrap().is_closed());
    }

    #[test]
    fn fixing_all_applies_every_offered_fix() {
        let mut app = app();
        app.open_validator();
        assert!(app.validator.errors.iter().any(|error| !error.fixes.is_empty()));
        app.fix_all_validation_errors();
        assert!(
            app.validator
                .errors
                .iter()
                .all(|error| error.fixes.is_empty())
        );
    }

    #[test]
    fn fixing_a_reversed_coastline_reverses_the_way() {
        let mut app = RosmApp::new(rosm_core::xml::parse_str(
            "<osm version='0.6'>\
               <node id='1' lat='0' lon='0'/><node id='2' lat='0' lon='1'/>\
               <node id='3' lat='1' lon='0'/><node id='4' lat='-1' lon='1'/>\
               <way id='10'><nd ref='1'/><nd ref='2'/><tag k='natural' v='coastline'/></way>\
               <way id='11'><nd ref='1'/><nd ref='3'/><tag k='natural' v='coastline'/></way>\
               <way id='12'><nd ref='4'/><nd ref='2'/><tag k='natural' v='coastline'/></way>\
             </osm>",
        ));
        app.open_validator();
        let index = app
            .validator
            .errors
            .iter()
            .position(|error| error.message == "Reversed coastline")
            .unwrap();
        app.fix_validation_error(index);
        assert_eq!(app.data().way(10).unwrap().nodes, vec![2, 1]);
        assert!(app.editor.undo());
        assert_eq!(app.data().way(10).unwrap().nodes, vec![1, 2]);
    }

    #[test]
    fn fixing_a_self_containing_relation_removes_the_member() {
        let mut app = RosmApp::new(rosm_core::xml::parse_str(
            "<osm version='0.6'>\
               <relation id='1'><member type='relation' ref='1' role=''/></relation>\
             </osm>",
        ));
        app.open_validator();
        let index = app
            .validator
            .errors
            .iter()
            .position(|error| error.message == "Relation contains itself as a member")
            .unwrap();
        app.fix_validation_error(index);
        assert!(app.data().relation(1).unwrap().members.is_empty());
    }
}
