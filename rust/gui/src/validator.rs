//! The validator window state and the run/select operations.
//!
//! The checks themselves are in `rosm_core::validation`; this module keeps the
//! result list and turns a clicked error into a selection.

use rosm_core::validation::{Primitive as ValidationPrimitive, ValidationError};

use crate::app::RosmApp;
use crate::osm::PrimitiveRef;

/// The validator panel: the last results and the highlighted row.
#[derive(Default)]
pub struct ValidatorState {
    pub open: bool,
    pub errors: Vec<ValidationError>,
    pub selected: Option<usize>,
}

impl ValidatorState {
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

    /// Runs every validator check over the editor's data.
    pub fn run_validator(&mut self) {
        let start = std::time::Instant::now();
        self.validator.errors = rosm_core::validation::validate(&self.editor.data);
        self.validator.selected = None;
        let elapsed = start.elapsed().as_secs_f64() * 1000.0;
        self.shell.set_status(format!(
            "Validator: {} error(s), {} warning(s) in {elapsed:.0} ms",
            self.validator.error_count(),
            self.validator.warning_count()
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
            self.shell
                .set_status(format!("{} is no longer in the data", primitive.label()));
        }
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
}
