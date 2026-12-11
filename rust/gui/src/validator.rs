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
    /// The outcome of the last Fix action, shown in the validator window:
    /// what was fixed and which fixes were skipped (and why).
    pub last_fix_summary: Option<String>,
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
        let label = fix.label();
        let result = self.apply_fix_batch(vec![fix]);
        self.invalidate_caches();
        self.run_validator();
        if result.applied == 1 {
            let summary = format!("Fixed: {label}");
            self.validator.last_fix_summary = Some(summary.clone());
            self.shell.set_status(format!("Validator: {summary}"));
        } else {
            let reason = result
                .skipped
                .first()
                .cloned()
                .unwrap_or_else(|| "nothing to do".to_owned());
            let summary = format!("Skipped: {reason}");
            self.validator.last_fix_summary = Some(summary.clone());
            self.shell.set_status(format!("Validator fix failed: {reason}"));
        }
    }

    /// Applies every fix of one error class (the visible findings of `test`),
    /// one undoable command each, then validates again.
    pub fn fix_validation_class(&mut self, test: &str) {
        let fixes: Vec<rosm_core::validation::Fix> = self
            .validator
            .errors
            .iter()
            .filter(|error| error.test == test)
            .filter_map(|error| error.fixes.first().cloned())
            .collect();
        if fixes.is_empty() {
            return;
        }
        let total = fixes.len();
        let result = self.apply_fix_batch(fixes);
        self.invalidate_caches();
        self.run_validator();
        let summary = format!(
            "{test}: fixed {} of {} finding(s){}",
            result.applied,
            total,
            skipped_suffix(&result)
        );
        self.validator.last_fix_summary = Some(summary.clone());
        self.shell.set_status(format!("Validator: {summary}"));
    }

    /// Applies every automatic fix, one undoable command each, and validates
    /// again. Fixes that would touch a primitive an earlier fix changed, or
    /// whose primitive is gone, are skipped with a message.
    pub fn fix_all_validation_errors(&mut self) {
        let fixes: Vec<rosm_core::validation::Fix> = self
            .validator
            .errors
            .iter()
            .filter_map(|error| error.fixes.first().cloned())
            .collect();
        let total = fixes.len();
        let result = self.apply_fix_batch(fixes);
        self.invalidate_caches();
        self.run_validator();
        let summary = format!(
            "Fixed {} of {} fix(es){}",
            result.applied,
            total,
            skipped_suffix(&result)
        );
        self.validator.last_fix_summary = Some(summary.clone());
        self.shell.set_status(format!("Validator: {summary}"));
    }

    /// Applies a batch of fixes in order. A fix is skipped when it targets a
    /// primitive an earlier fix already changed (the two would conflict) or
    /// when the editor rejects it because the primitive is missing.
    fn apply_fix_batch(&mut self, fixes: Vec<rosm_core::validation::Fix>) -> FixBatchResult {
        let mut result = FixBatchResult::default();
        let mut touched: Vec<ValidationPrimitive> = Vec::new();
        for fix in fixes {
            let targets = fix.targets();
            if let Some(target) = targets.iter().find(|target| touched.contains(target)) {
                result.skipped.push(format!(
                    "{}: {} was already changed by another fix",
                    fix.label(),
                    target.label()
                ));
                continue;
            }
            match self.editor.apply_validation_fix(&fix) {
                Ok(()) => {
                    result.applied += 1;
                    touched.extend(targets);
                }
                Err(error) => result.skipped.push(format!("{}: {error}", fix.label())),
            }
        }
        result
    }
}

/// The applied/skipped counts of one Fix action.
#[derive(Default)]
struct FixBatchResult {
    applied: usize,
    skipped: Vec<String>,
}

fn skipped_suffix(result: &FixBatchResult) -> String {
    if result.skipped.is_empty() {
        String::new()
    } else {
        format!(
            ", {} skipped ({})",
            result.skipped.len(),
            result.skipped.join("; ")
        )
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

    fn fix_app(osm: &str) -> RosmApp {
        let mut app = RosmApp::new(rosm_core::xml::parse_str(osm));
        app.open_validator();
        app
    }

    fn fixable_index(app: &RosmApp, test: &str) -> usize {
        app.validator
            .errors
            .iter()
            .position(|error| error.test == test && !error.fixes.is_empty())
            .unwrap_or_else(|| panic!("no fixable {test} finding: {:?}", app.validator.errors))
    }

    #[test]
    fn fixing_duplicated_nodes_merges_them_and_undo_restores() {
        let mut app = fix_app(
            "<osm version='0.6'>\
               <node id='1' lat='1' lon='1'><tag k='amenity' v='bench'/></node>\
               <node id='2' lat='1' lon='1'><tag k='amenity' v='bench'/></node>\
               <node id='3' lat='2' lon='2'/>\
               <way id='10'><nd ref='1'/><nd ref='3'/><tag k='highway' v='service'/></way>\
             </osm>",
        );
        let index = fixable_index(&app, "Duplicated nodes");
        assert!(matches!(
            app.validator.errors[index].fixes.as_slice(),
            [rosm_core::validation::Fix::MergeNodes(_)]
        ));
        app.fix_validation_error(index);
        assert!(app.data().node(2).unwrap().deleted);
        assert!(
            app.validator
                .errors
                .iter()
                .all(|error| error.test != "Duplicated nodes"),
            "a second run must not report it: {:?}",
            app.validator.errors
        );
        assert!(app.editor.undo());
        assert!(!app.data().node(2).unwrap().deleted);
    }

    #[test]
    fn fixing_duplicated_ways_deletes_the_extra_and_undo_restores() {
        let mut app = fix_app(
            "<osm version='0.6'>\
               <node id='1' lat='1' lon='1'/><node id='2' lat='1.001' lon='1.001'/>\
               <way id='10'><nd ref='1'/><nd ref='2'/><tag k='highway' v='path'/></way>\
               <way id='11'><nd ref='1'/><nd ref='2'/><tag k='highway' v='path'/></way>\
             </osm>",
        );
        let index = fixable_index(&app, "Duplicated ways");
        app.fix_validation_error(index);
        assert!(app.data().way(11).unwrap().deleted);
        assert!(
            app.validator
                .errors
                .iter()
                .all(|error| error.test != "Duplicated ways")
        );
        assert!(app.editor.undo());
        assert!(!app.data().way(11).unwrap().deleted);
    }

    #[test]
    fn fixing_an_unclosed_way_closes_it_and_undo_restores() {
        let mut app = fix_app(
            "<osm version='0.6'>\
               <node id='1' lat='1' lon='1'/><node id='2' lat='1' lon='1.001'/>\
               <node id='3' lat='1.001' lon='1.001'/>\
               <way id='10'><nd ref='1'/><nd ref='2'/><nd ref='3'/>\
                 <tag k='building' v='yes'/></way>\
             </osm>",
        );
        let index = fixable_index(&app, "Unclosed Ways");
        app.fix_validation_error(index);
        assert!(app.data().way(10).unwrap().is_closed());
        assert!(
            app.validator
                .errors
                .iter()
                .all(|error| error.test != "Unclosed Ways")
        );
        assert!(app.editor.undo());
        assert!(!app.data().way(10).unwrap().is_closed());
    }

    #[test]
    fn fixing_an_empty_way_deletes_it_and_undo_restores() {
        let mut app = fix_app(
            "<osm version='0.6'><way id='11'/></osm>",
        );
        let index = fixable_index(&app, "Untagged, empty and one node ways");
        app.fix_validation_error(index);
        assert!(app.data().way(11).unwrap().deleted);
        assert!(
            app.validator
                .errors
                .iter()
                .all(|error| error.message != "Empty ways")
        );
        assert!(app.editor.undo());
        assert!(!app.data().way(11).unwrap().deleted);
    }

    #[test]
    fn fixing_a_contained_building_deletes_the_inner_outline_and_undo_restores() {
        let mut app = fix_app(
            "<osm version='0.6'>\
               <node id='1' lat='0' lon='0'/><node id='2' lat='0' lon='0.002'/>\
               <node id='3' lat='0.002' lon='0.002'/><node id='4' lat='0.002' lon='0'/>\
               <way id='10'><nd ref='1'/><nd ref='2'/><nd ref='3'/><nd ref='4'/><nd ref='1'/>\
                 <tag k='building' v='yes'/></way>\
               <node id='5' lat='0.0005' lon='0.0005'/><node id='6' lat='0.0005' lon='0.0015'/>\
               <node id='7' lat='0.0015' lon='0.0015'/><node id='8' lat='0.0015' lon='0.0005'/>\
               <way id='11'><nd ref='5'/><nd ref='6'/><nd ref='7'/><nd ref='8'/><nd ref='5'/>\
                 <tag k='building' v='yes'/></way>\
             </osm>",
        );
        let index = app
            .validator
            .errors
            .iter()
            .position(|error| {
                error.message == "Building inside building" && !error.fixes.is_empty()
            })
            .unwrap_or_else(|| panic!("no contained building fix: {:?}", app.validator.errors));
        app.fix_validation_error(index);
        assert!(app.data().way(11).unwrap().deleted);
        assert!(
            app.validator
                .errors
                .iter()
                .all(|error| error.message != "Building inside building")
        );
        assert!(app.editor.undo());
        assert!(!app.data().way(11).unwrap().deleted);
    }

    #[test]
    fn a_fix_on_a_missing_primitive_is_a_no_op_with_a_message_for_every_fixer() {
        let cases = [
            (
                "<osm version='0.6'>\
                   <node id='1' lat='1' lon='1'><tag k='amenity' v='bench'/></node>\
                   <node id='2' lat='1' lon='1'><tag k='amenity' v='bench'/></node>\
                   <node id='3' lat='2' lon='2'/>\
                   <way id='10'><nd ref='1'/><nd ref='3'/><tag k='highway' v='service'/></way>\
                 </osm>",
                "Duplicated nodes",
            ),
            (
                "<osm version='0.6'>\
                   <node id='1' lat='1' lon='1'/><node id='2' lat='1.001' lon='1.001'/>\
                   <way id='10'><nd ref='1'/><nd ref='2'/><tag k='highway' v='path'/></way>\
                   <way id='11'><nd ref='1'/><nd ref='2'/><tag k='highway' v='path'/></way>\
                 </osm>",
                "Duplicated ways",
            ),
            (
                "<osm version='0.6'>\
                   <node id='1' lat='1' lon='1'/><node id='2' lat='1' lon='1.001'/>\
                   <node id='3' lat='1.001' lon='1.001'/>\
                   <way id='10'><nd ref='1'/><nd ref='2'/><nd ref='3'/>\
                     <tag k='building' v='yes'/></way>\
                 </osm>",
                "Unclosed Ways",
            ),
            (
                "<osm version='0.6'><way id='11'/></osm>",
                "Untagged, empty and one node ways",
            ),
            (
                "<osm version='0.6'>\
                   <node id='1' lat='0' lon='0'/><node id='2' lat='0' lon='0.002'/>\
                   <node id='3' lat='0.002' lon='0.002'/><node id='4' lat='0.002' lon='0'/>\
                   <way id='10'><nd ref='1'/><nd ref='2'/><nd ref='3'/><nd ref='4'/><nd ref='1'/>\
                     <tag k='building' v='yes'/></way>\
                   <node id='5' lat='0.0005' lon='0.0005'/><node id='6' lat='0.0005' lon='0.0015'/>\
                   <node id='7' lat='0.0015' lon='0.0015'/><node id='8' lat='0.0015' lon='0.0005'/>\
                   <way id='11'><nd ref='5'/><nd ref='6'/><nd ref='7'/><nd ref='8'/><nd ref='5'/>\
                     <tag k='building' v='yes'/></way>\
                 </osm>",
                "Tag checker (MapCSS based)",
            ),
        ];
        for (osm, test) in cases {
            let mut app = fix_app(osm);
            let index = fixable_index(&app, test);
            let target = app.validator.errors[index].fixes[0].targets()[0];
            let target = match target {
                rosm_core::validation::Primitive::Node(id) => {
                    rosm_core::editor::Primitive::Node(id)
                }
                rosm_core::validation::Primitive::Way(id) => {
                    rosm_core::editor::Primitive::Way(id)
                }
                rosm_core::validation::Primitive::Relation(id) => {
                    rosm_core::editor::Primitive::Relation(id)
                }
            };
            app.editor.delete(target).unwrap();
            let undo = app.editor.undo_len();
            app.fix_validation_error(index);
            assert_eq!(
                app.editor.undo_len(),
                undo,
                "{test}: the failed fix adds no undo step"
            );
            assert!(
                app.validator
                    .last_fix_summary
                    .as_deref()
                    .is_some_and(|summary| summary.starts_with("Skipped:")),
                "{test}: {:?}",
                app.validator.last_fix_summary
            );
            assert!(
                app.shell.status.contains("failed"),
                "{test}: {}",
                app.shell.status
            );
        }
    }

    #[test]
    fn fix_all_skips_a_fix_that_conflicts_with_an_applied_one() {
        let mut app = fix_app(
            "<osm version='0.6'>\
               <node id='1' lat='1' lon='1'/><node id='2' lat='1' lon='1'/>\
             </osm>",
        );
        app.fix_all_validation_errors();
        let summary = app.validator.last_fix_summary.as_deref().unwrap();
        assert!(summary.contains("skipped"), "{summary}");
        let live = app
            .data()
            .nodes
            .values()
            .filter(|node| !node.deleted)
            .count();
        assert_eq!(live, 1, "the merged duplicate is the only live node");
    }

    #[test]
    fn fixing_a_class_applies_every_visible_fix_of_that_class() {
        let mut app = fix_app(
            "<osm version='0.6'>\
               <node id='1' lat='1' lon='1'/><node id='2' lat='1' lon='1.001'/>\
               <node id='3' lat='1.001' lon='1.001'/>\
               <node id='4' lat='2' lon='2'/><node id='5' lat='2' lon='2.001'/>\
               <node id='6' lat='2.001' lon='2.001'/>\
               <way id='10'><nd ref='1'/><nd ref='2'/><nd ref='3'/>\
                 <tag k='building' v='yes'/></way>\
               <way id='11'><nd ref='4'/><nd ref='5'/><nd ref='6'/>\
                 <tag k='building' v='yes'/></way>\
             </osm>",
        );
        let count = app
            .validator
            .errors
            .iter()
            .filter(|error| error.test == "Unclosed Ways" && !error.fixes.is_empty())
            .count();
        assert_eq!(count, 2);
        app.fix_validation_class("Unclosed Ways");
        assert!(
            app.validator
                .errors
                .iter()
                .all(|error| error.test != "Unclosed Ways")
        );
        let summary = app.validator.last_fix_summary.as_deref().unwrap();
        assert!(summary.starts_with("Unclosed Ways: fixed 2 of 2"), "{summary}");
        assert!(app.data().way(10).unwrap().is_closed());
        assert!(app.data().way(11).unwrap().is_closed());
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
