//! Port of `org.openstreetmap.josm.data.validation.tests.WronglyOrderedWays`.
//!
//! Closed coastline and land ways must be counter-clockwise so the land stays
//! on the left of the way direction.

use crate::model::DataSet;

use super::{Primitive, Severity, ValidationError, is_clockwise};

const TEST_NAME: &str = "Wrongly Ordered Ways";

pub(super) fn run(data: &DataSet) -> Vec<ValidationError> {
    let mut errors = Vec::new();
    for way in data.ways.values() {
        if way.deleted || !way.is_closed() {
            continue;
        }
        let Some(natural) = way.tags.get("natural") else {
            continue;
        };
        let message = match natural {
            "coastline" if is_clockwise(data, &way.nodes) => {
                "Reversed coastline: land not on left side"
            }
            "land" if is_clockwise(data, &way.nodes) => "Reversed land: land not on left side",
            _ => continue,
        };
        errors.push(ValidationError::new(
            TEST_NAME,
            message,
            None,
            Severity::Warning,
            vec![Primitive::Way(way.id)],
        ));
    }
    errors
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flags_clockwise_coastline_and_land_but_not_counter_clockwise() {
        // This square (lon/lat pairs) runs clockwise: (0,0) (0,1) (1,1) (1,0).
        let data = crate::xml::parse_str(
            r#"<osm version="0.6">
                 <node id="1" lat="0" lon="0"/><node id="2" lat="1" lon="0"/>
                 <node id="3" lat="1" lon="1"/><node id="4" lat="0" lon="1"/>
                 <way id="10"><nd ref="1"/><nd ref="2"/><nd ref="3"/><nd ref="4"/><nd ref="1"/>
                   <tag k="natural" v="coastline"/></way>
                 <way id="11"><nd ref="1"/><nd ref="2"/><nd ref="3"/><nd ref="4"/><nd ref="1"/>
                   <tag k="natural" v="land"/></way>
                 <way id="12"><nd ref="1"/><nd ref="4"/><nd ref="3"/><nd ref="2"/><nd ref="1"/>
                   <tag k="natural" v="coastline"/></way>
                 <way id="13"><nd ref="1"/><nd ref="2"/><nd ref="3"/>
                   <tag k="natural" v="coastline"/></way>
               </osm>"#,
        );
        let errors = run(&data);
        let reported: Vec<(i64, &str)> = errors
            .iter()
            .map(|error| (error.primitives[0].id(), error.message.as_str()))
            .collect();
        assert_eq!(
            reported,
            [
                (10, "Reversed coastline: land not on left side"),
                (11, "Reversed land: land not on left side"),
            ]
        );
        assert!(
            errors
                .iter()
                .all(|error| error.severity == Severity::Warning)
        );
    }
}
