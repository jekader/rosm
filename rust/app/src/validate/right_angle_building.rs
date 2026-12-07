//! Port of `org.openstreetmap.josm.data.validation.tests.RightAngleBuildingTest`.
//!
//! Reports closed building ways with a corner whose angle is close to, but not exactly, a
//! right angle (1°..10° away by default), i.e. buildings that should be orthogonalized.
//! Angles are measured in the active EPSG:3857 projection like `Way.getAngles` on
//! `EastNorth`; only ways whose every node is inside the download area are checked.

use crate::osm::{DataSet, Tags, Way};
use crate::validate::{Prim, Severity, TestError, java_string_hash};

const TEST_CLASS: &str = "org.openstreetmap.josm.data.validation.tests.RightAngleBuildingTest";
const TEST_NAME: &str = "Almost right angle buildings";
const MAX_ANGLE_DELTA: f64 = 10.0;
const MIN_ANGLE_DELTA: f64 = 1.0;

pub fn run(ds: &DataSet) -> Vec<TestError> {
    let projection = crate::proj::build_projection("+init=epsg:3857").expect("EPSG:3857");
    let mut errors = Vec::new();
    for way in &ds.ways {
        if !way.is_closed() || !is_building(&way.tags) || !in_downloaded_area_strict(ds, way) {
            continue;
        }
        for (angle, node) in way_angles(ds, &projection, way) {
            if check_angle(angle) {
                errors.push(TestError {
                    message: "Building with an almost square angle".to_string(),
                    description: None,
                    code: java_string_hash(TEST_CLASS),
                    fixable: false,
                    fix: None,
                    severity: Severity::Other,
                    test: TEST_NAME,
                    primitives: vec![Prim::Way(way.id)],
                    highlighted: vec![Prim::Node(node)],
                    highlighted_segments: Vec::new(),
                });
                break;
            }
        }
    }
    errors
}

/// `Test.isBuilding`: `hasTagDifferent("building", "no", "entrance")`.
fn is_building(tags: &Tags) -> bool {
    tags.contains_key("building") && !matches!(tags.get("building"), Some("no" | "entrance"))
}

/// `IN_DOWNLOADED_AREA_STRICT` (`InDataSourceArea(true)`): every node must be in one of
/// the data source bounds. With no bounds the predicate is false.
fn in_downloaded_area_strict(ds: &DataSet, way: &Way) -> bool {
    let Some(bounds) = ds.bounds else {
        return false;
    };
    way.nodes.iter().all(|id| {
        ds.node(*id)
            .is_some_and(|node| bounds.contains(node.lon, node.lat))
    })
}

fn check_angle(angle: f64) -> bool {
    let difference = (angle - 90.0).abs();
    difference > MIN_ANGLE_DELTA && difference < MAX_ANGLE_DELTA
}

/// `Way.getAngles`: the corner at every inner node, then the corner at the first node
/// between the second-to-last node and the second node.
fn way_angles(ds: &DataSet, projection: &crate::proj::Projection, way: &Way) -> Vec<(f64, i64)> {
    let mut angles = Vec::new();
    if way.nodes.len() < 2 {
        return angles;
    }
    for i in 1..way.nodes.len() - 1 {
        let (Some(n0), Some(n1), Some(n2)) = (
            east_north(ds, projection, way.nodes[i - 1]),
            east_north(ds, projection, way.nodes[i]),
            east_north(ds, projection, way.nodes[i + 1]),
        ) else {
            continue;
        };
        angles.push((normalized_degrees(corner_angle(n0, n1, n2)), way.nodes[i]));
    }
    let (Some(n0), Some(n1), Some(n2)) = (
        east_north(ds, projection, way.nodes[way.nodes.len() - 2]),
        east_north(ds, projection, way.nodes[0]),
        east_north(ds, projection, way.nodes[1]),
    ) else {
        return angles;
    };
    angles.push((normalized_degrees(corner_angle(n0, n1, n2)), way.nodes[0]));
    angles
}

fn east_north(ds: &DataSet, projection: &crate::proj::Projection, id: i64) -> Option<(f64, f64)> {
    let node = ds.node(id)?;
    Some(projection.latlon2east_north(node.lat, node.lon))
}

/// `Geometry.getNormalizedAngleInDegrees`: `abs(180 * angle / PI)`.
fn normalized_degrees(angle: f64) -> f64 {
    (180.0 * angle / std::f64::consts::PI).abs()
}

/// `Geometry.getCornerAngle`: `segmentAngle(common, p1) - segmentAngle(common, p3)` folded
/// into `(-PI, PI]`.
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::osm::{Bounds, Node, Tags};

    fn add_node(ds: &mut DataSet, id: i64, lon: f64, lat: f64) {
        ds.nodes.push(Node {
            id,
            lon,
            lat,
            tags: Tags::new(),
        });
    }

    fn add_building(ds: &mut DataSet, id: i64, nodes: &[i64]) {
        let mut tags = Tags::new();
        tags.put("building", "yes");
        ds.ways.push(Way {
            id,
            nodes: nodes.to_vec(),
            tags,
        });
    }

    fn world_bounds() -> Bounds {
        Bounds {
            min_lat: -80.0,
            min_lon: -170.0,
            max_lat: 80.0,
            max_lon: 170.0,
        }
    }

    #[test]
    fn right_angle_building_is_fine() {
        let mut ds = DataSet {
            bounds: Some(world_bounds()),
            ..Default::default()
        };
        add_node(&mut ds, 1, 0.0, 0.0);
        add_node(&mut ds, 2, 0.0, 1.0);
        add_node(&mut ds, 3, 1.0, 1.0);
        add_node(&mut ds, 4, 1.0, 0.0);
        add_building(&mut ds, 10, &[1, 2, 3, 4, 1]);
        assert!(run(&ds).is_empty());
    }

    #[test]
    fn almost_square_angle_is_reported() {
        let mut ds = DataSet {
            bounds: Some(world_bounds()),
            ..Default::default()
        };
        add_node(&mut ds, 1, 0.0, 0.0);
        add_node(&mut ds, 2, 0.0, 1.0);
        add_node(&mut ds, 3, 1.0, 1.09);
        add_node(&mut ds, 4, 1.0, 0.0);
        add_building(&mut ds, 10, &[1, 2, 3, 4, 1]);
        let errors = run(&ds);
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert_eq!(errors[0].message, "Building with an almost square angle");
        assert_eq!(errors[0].severity, Severity::Other);
        assert_eq!(errors[0].primitives, vec![Prim::Way(10)]);
        assert_eq!(errors[0].highlighted.len(), 1);
    }

    #[test]
    fn building_outside_bounds_is_ignored() {
        let mut ds = DataSet {
            bounds: Some(Bounds {
                min_lat: 10.0,
                min_lon: 10.0,
                max_lat: 20.0,
                max_lon: 20.0,
            }),
            ..Default::default()
        };
        add_node(&mut ds, 1, 0.0, 0.0);
        add_node(&mut ds, 2, 0.0, 1.0);
        add_node(&mut ds, 3, 1.0, 1.2);
        add_node(&mut ds, 4, 1.0, 0.0);
        add_building(&mut ds, 10, &[1, 2, 3, 4, 1]);
        assert!(run(&ds).is_empty());
        // Without bounds the strict predicate never holds either.
        ds.bounds = None;
        assert!(run(&ds).is_empty());
    }

    #[test]
    fn non_building_is_ignored() {
        let mut ds = DataSet {
            bounds: Some(world_bounds()),
            ..Default::default()
        };
        add_node(&mut ds, 1, 0.0, 0.0);
        add_node(&mut ds, 2, 0.0, 1.0);
        add_node(&mut ds, 3, 1.0, 1.2);
        add_node(&mut ds, 4, 1.0, 0.0);
        ds.ways.push(Way {
            id: 10,
            nodes: vec![1, 2, 3, 4, 1],
            tags: Tags::new(),
        });
        assert!(run(&ds).is_empty());
    }
}
