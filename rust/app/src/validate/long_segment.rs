//! Port of `org.openstreetmap.josm.data.validation.tests.LongSegment`.

use crate::osm::DataSet;
use crate::validate::{java_string_hash, Prim, SegmentRef, Severity, TestError};

const TEST_CLASS: &str = "org.openstreetmap.josm.data.validation.tests.LongSegment";
const TEST_NAME: &str = "Long segments";
/// `validator.maximum.segment.length` default, in metres.
const MAX_LENGTH: f64 = 15_000.0;
/// `WGS84.a`, the semi-major axis used by `ILatLon.greatCircleDistance`.
const WGS84_A: f64 = 6_378_137.0;

pub fn run(ds: &DataSet) -> Vec<TestError> {
    let mut errors = Vec::new();
    for way in &ds.ways {
        if ignore_way(way) {
            continue;
        }
        for index in 0..way.nodes.len().saturating_sub(1) {
            let (Some(first), Some(second)) = (ds.node(way.nodes[index]), ds.node(way.nodes[index + 1]))
            else {
                continue;
            };
            let length = great_circle_distance(first.lat, first.lon, second.lat, second.lon);
            if length > MAX_LENGTH {
                let kilometers = (length / 1000.0) as i64;
                errors.push(TestError {
                    message: "Long segments".to_string(),
                    description: Some(format!("Very long segment of {kilometers} kilometers")),
                    code: java_string_hash(TEST_CLASS),
                    fixable: false,
                    severity: Severity::Warning,
                    test: TEST_NAME,
                    primitives: vec![Prim::Way(way.id)],
                    highlighted: Vec::new(),
                    highlighted_segments: vec![SegmentRef { way: way.id, first: way.nodes[index], second: way.nodes[index + 1] }],
                });
            }
        }
    }
    errors
}

fn ignore_way(way: &crate::osm::Way) -> bool {
    way.tags.contains_key("boundary")
        || way.tags.get("route") == Some("ferry")
        || way.tags.get("bay") == Some("fjord")
        || way.tags.get("natural") == Some("strait")
}

/// `ILatLon.greatCircleDistance`: Haversine on `WGS84.a`.
fn great_circle_distance(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    let sin_half_lat = ((lat2 - lat1).to_radians() / 2.0).sin();
    let sin_half_lon = ((lon2 - lon1).to_radians() / 2.0).sin();
    let d = 2.0
        * WGS84_A
        * (sin_half_lat * sin_half_lat
            + lat1.to_radians().cos() * lat2.to_radians().cos() * sin_half_lon * sin_half_lon)
            .sqrt()
            .asin();
    if d.is_nan() {
        std::f64::consts::PI * WGS84_A
    } else {
        d
    }
}
