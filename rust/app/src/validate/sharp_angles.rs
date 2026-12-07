//! Port of `org.openstreetmap.josm.data.validation.tests.SharpAngles`.
//!
//! Angles are measured in the active EPSG:3857 projection, exactly like
//! `Geometry.getCornerAngle` on `EastNorth`. The default preferences suppress the "Other"
//! severity, so only corners below 30° become warnings; 30°..45° stays silent.

use crate::osm::{DataSet, Tags, Way};
use crate::validate::{Prim, Severity, TestError, java_string_hash};

const TEST_CLASS: &str = "org.openstreetmap.josm.data.validation.tests.SharpAngles";
const TEST_NAME: &str = "Sharp angles";
const MAX_ANGLE: f64 = 45.0;
const MAX_LENGTH: f64 = 10.0;

const IGNORE_HIGHWAYS: &[&str] = &["platform", "rest_area", "services", "via_ferrata"];
const IGNORE_RAILWAY: &[&str] = &[
    "crossing_box",
    "loading_ramp",
    "platform",
    "roundhouse",
    "signal_box",
    "station",
    "traverser",
    "wash",
    "workshop",
];

pub fn run(ds: &DataSet) -> Vec<TestError> {
    let projection = crate::proj::build_projection("+init=epsg:3857").expect("EPSG:3857");
    let mut errors = Vec::new();
    for way in &ds.ways {
        if should_test(&way.tags) {
            check_way(ds, &projection, way, &mut errors);
        }
    }
    errors
}

fn should_test(tags: &Tags) -> bool {
    if tags.get("area") == Some("yes") {
        return false;
    }
    (tags.contains_key("highway")
        && !tags.contains_key("via_ferrata_scale")
        && !tags
            .get("highway")
            .is_some_and(|value| IGNORE_HIGHWAYS.contains(&value)))
        || (tags.contains_key("railway")
            && !tags
                .get("railway")
                .is_some_and(|value| IGNORE_RAILWAY.contains(&value)))
}

#[allow(unused_assignments)]
fn check_way(
    ds: &DataSet,
    projection: &crate::proj::Projection,
    way: &Way,
    errors: &mut Vec<TestError>,
) {
    let mut node1: Option<i64> = None;
    let mut node2: Option<i64> = None;
    let mut node3: Option<i64> = None;
    let mut i: i32 = -2;
    for &node in &way.nodes {
        node1 = node2;
        node2 = node3;
        node3 = Some(node);
        check_angle(ds, projection, way, node1, node2, node3, i, false, errors);
        i += 1;
    }
    if way.is_closed() && way.nodes.len() > 2 {
        node1 = node2;
        node2 = node3;
        node3 = way.nodes.get(1).copied();
        check_angle(ds, projection, way, node1, node2, node3, i, true, errors);
    }
}

#[allow(clippy::too_many_arguments)]
fn check_angle(
    ds: &DataSet,
    projection: &crate::proj::Projection,
    way: &Way,
    node1: Option<i64>,
    node2: Option<i64>,
    node3: Option<i64>,
    i: i32,
    last: bool,
    errors: &mut Vec<TestError>,
) {
    let (Some(node1), Some(node2), Some(node3)) = (node1, node2, node3) else {
        return;
    };
    let (Some(p1), Some(p2), Some(p3)) = (
        east_north(ds, projection, node1),
        east_north(ds, projection, node2),
        east_north(ds, projection, node3),
    ) else {
        return;
    };
    let angle = corner_angle(p1, p2, p3).abs().to_degrees();
    if angle >= MAX_ANGLE {
        return;
    }
    let ws1 = i;
    let ws2 = if last { 0 } else { i + 1 };
    let (Some(&a1), Some(&a2), Some(&b1), Some(&b2)) = (
        way.nodes.get(ws1 as usize),
        way.nodes.get(ws1 as usize + 1),
        way.nodes.get(ws2 as usize),
        way.nodes.get(ws2 as usize + 1),
    ) else {
        return;
    };
    let (Some(d1), Some(d2)) = (
        distance(ds, projection, a1, a2),
        distance(ds, projection, b1, b2),
    ) else {
        return;
    };
    let shorter = d1.min(d2);
    if shorter >= MAX_LENGTH {
        return;
    }
    let severity = if angle < MAX_ANGLE * 2.0 / 3.0 {
        Severity::Warning
    } else {
        // `validator.other` and `validator.otherUpload` default to false.
        return;
    };
    errors.push(TestError {
        message: "Sharp angle".to_string(),
        description: None,
        code: java_string_hash(TEST_CLASS),
        fixable: false,
        fix: None,
        severity,
        test: TEST_NAME,
        primitives: vec![Prim::Way(way.id)],
        highlighted: vec![Prim::Node(node2)],
        highlighted_segments: Vec::new(),
    });
}

fn east_north(ds: &DataSet, projection: &crate::proj::Projection, id: i64) -> Option<(f64, f64)> {
    let node = ds.node(id)?;
    Some(projection.latlon2east_north(node.lat, node.lon))
}

fn distance(ds: &DataSet, projection: &crate::proj::Projection, a: i64, b: i64) -> Option<f64> {
    let (ax, ay) = east_north(ds, projection, a)?;
    let (bx, by) = east_north(ds, projection, b)?;
    let dx = ax - bx;
    let dy = ay - by;
    Some((dx * dx + dy * dy).sqrt())
}

/// `Geometry.getCornerAngle`: `segmentAngle(common, p1) - segmentAngle(common, p3)`.
fn corner_angle(p1: (f64, f64), common: (f64, f64), p3: (f64, f64)) -> f64 {
    let mut result = segment_angle(common, p1) - segment_angle(common, p3);
    if result <= -std::f64::consts::PI {
        result += 2.0 * std::f64::consts::PI;
    }
    if result > std::f64::consts::PI {
        result -= 2.0 * std::f64::consts::PI;
    }
    result
}

fn segment_angle(common: (f64, f64), other: (f64, f64)) -> f64 {
    (other.1 - common.1).atan2(other.0 - common.0)
}
