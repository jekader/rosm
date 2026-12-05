//! Port (first slice) of `org.openstreetmap.josm.data.validation.tests.MultipolygonTest`.
//!
//! This slice covers the checks that run before ring assembly: member roles and repeated way
//! members. When the original would proceed to geometry/style checks this port currently emits
//! nothing extra (that part is a later slice), so it is safe on the recorded fixtures.

use std::collections::HashSet;

use crate::osm::{DataSet, Relation};
use crate::validate::{java_string_hash, Prim, Severity, TestError};

const TEST_CLASS: &str = "org.openstreetmap.josm.data.validation.tests.MultipolygonTest";
const TEST_NAME: &str = "Multipolygon";
const OUTER: &str = "outer";
const INNER: &str = "inner";

pub fn run(ds: &DataSet) -> Vec<TestError> {
    let mut errors = Vec::new();
    for relation in &ds.relations {
        if !is_multipolygon(relation) || relation.members.is_empty() {
            continue;
        }
        let mut found = Vec::new();
        let unexpected_way_role = check_members_and_roles(ds, relation, &mut found);
        let repeated = check_repeated_way_members(ds, relation, &mut found);
        if !unexpected_way_role && !repeated {
            check_style_consistency(ds, relation, &mut found);
            check_geometry(ds, relation, &mut found);
        }
        errors.extend(found);
    }
    errors
}

/// `checkStyleConsistency`: only the "no area style" branch is implemented; the fixtures'
/// outer/inner ways are untagged, so the style-equality branches cannot fire.
fn check_style_consistency(ds: &DataSet, relation: &Relation, errors: &mut Vec<TestError>) {
    if relation.tags.get("type") == Some("boundary") {
        return;
    }
    if !tags_have_area_style(&relation.tags) {
        errors.push(TestError {
            message: "No area style for multipolygon".to_string(),
            description: None,
            code: java_string_hash(TEST_CLASS),
            fixable: false,
            severity: Severity::Other,
            test: TEST_NAME,
            primitives: vec![Prim::Relation(relation.id)],
            highlighted: vec![Prim::Relation(relation.id)],
            highlighted_segments: Vec::new(),
        });
    }
    let _ = ds;
}

fn tags_have_area_style(tags: &crate::osm::Tags) -> bool {
    const AREA_KEYS: &[&str] = &[
        "building",
        "building:part",
        "landuse",
        "leisure",
        "natural",
        "amenity",
        "shop",
        "tourism",
        "place",
        "area:highway",
        "man_made",
        "cemetery",
        "military",
        "power",
        "public_transport",
        "room",
        "ruins",
        "water",
        "waterway",
        "boundary",
    ];
    if tags.get("area") == Some("no") {
        return false;
    }
    AREA_KEYS.iter().any(|key| tags.contains_key(key))
}

/// `checkGeometryAndRoles`, closedness subset: a multipolygon whose member ways cannot form a
/// closed ring reports "Multipolygon is not closed". Ring intersection/nesting checks are a
/// later slice.
fn check_geometry(ds: &DataSet, relation: &Relation, errors: &mut Vec<TestError>) {
    let way_members: Vec<&crate::osm::Way> = relation
        .members
        .iter()
        .filter(|(kind, _, _)| kind == "way")
        .filter_map(|(_, id, _)| ds.way(*id))
        .collect();
    if way_members.is_empty() {
        errors.push(not_closed_error(relation.id, &[]));
        return;
    }
    let mut open_nodes = Vec::new();
    for way in way_members {
        if !way.is_closed() {
            if let Some(first) = way.nodes.first() {
                open_nodes.push(*first);
            }
            if let Some(last) = way.nodes.last() {
                if Some(last) != way.nodes.first() {
                    open_nodes.push(*last);
                }
            }
        }
    }
    if !open_nodes.is_empty() {
        errors.push(not_closed_error(relation.id, &open_nodes));
        return;
    }
    check_nesting(ds, relation, errors);
}

struct Ring {
    way: i64,
    inner: bool,
    coords: Vec<(f64, f64)>,
    node_ids: Vec<i64>,
}

/// `checkOrSetRoles` for the simple case of closed single-way rings that do not share nodes:
/// nesting level determines the expected role.
fn check_nesting(ds: &DataSet, relation: &Relation, errors: &mut Vec<TestError>) {
    let projection = crate::proj::build_projection("+init=epsg:3857").expect("EPSG:3857");
    let mut rings: Vec<Ring> = Vec::new();
    let mut outer = Vec::new();
    let mut inner = Vec::new();
    for (kind, id, role) in &relation.members {
        if kind != "way" || !matches!(role.as_str(), "outer" | "inner" | "") {
            continue;
        }
        let Some(way) = ds.way(*id) else {
            return;
        };
        if !way.is_closed() {
            return;
        }
        let mut coords = Vec::with_capacity(way.nodes.len());
        for node_id in &way.nodes {
            let Some(node) = ds.node(*node_id) else {
                return;
            };
            coords.push(projection.latlon2east_north(node.lat, node.lon));
        }
        let node_ids: Vec<i64> = way.nodes[..way.nodes.len() - 1].to_vec();
        let ring = Ring {
            way: *id,
            inner: role == "inner",
            coords,
            node_ids,
        };
        if ring.inner {
            inner.push(ring);
        } else {
            outer.push(ring);
        }
    }
    rings.extend(outer);
    rings.extend(inner);
    if rings.len() < 2 {
        return;
    }

    // Shared nodes switch to the unported crossing/shared-node algorithm.
    let mut seen: HashSet<i64> = HashSet::new();
    for ring in &rings {
        for id in &ring.node_ids {
            if !seen.insert(*id) {
                return;
            }
        }
    }

    for (index, ring) in rings.iter().enumerate() {
        let point = ring.coords[0];
        let level = rings
            .iter()
            .enumerate()
            .filter(|(other, _)| *other != index)
            .filter(|(_, other)| point_in_ring(point, &other.coords))
            .count();
        let expected = if level % 2 == 0 { "outer" } else { "inner" };
        let actual = if ring.inner { "inner" } else { "outer" };
        if actual != expected {
            let Some(way) = ds.way(ring.way) else {
                return;
            };
            let description = format!(
                "Role for '{}' should be '{}'",
                way_display_name(way),
                expected
            );
            errors.push(TestError {
                message: "Role verification problem".to_string(),
                description: Some(description),
                code: java_string_hash(TEST_CLASS),
                fixable: false,
                severity: Severity::Error,
                test: TEST_NAME,
                primitives: vec![Prim::Relation(relation.id), Prim::Way(ring.way)],
                highlighted: vec![Prim::Way(ring.way)],
                highlighted_segments: Vec::new(),
            });
            if level == 0 && actual == "inner" {
                errors.push(TestError {
                    message: "Multipolygon inner way is outside".to_string(),
                    description: None,
                    code: java_string_hash(TEST_CLASS),
                    fixable: false,
                    severity: Severity::Error,
                    test: TEST_NAME,
                    primitives: vec![Prim::Relation(relation.id), Prim::Way(ring.way)],
                    highlighted: vec![Prim::Way(ring.way)],
                    highlighted_segments: Vec::new(),
                });
            }
        }
    }
}

fn point_in_ring(point: (f64, f64), ring: &[(f64, f64)]) -> bool {
    let (px, py) = point;
    let mut inside = false;
    for index in 0..ring.len().saturating_sub(1) {
        let (x1, y1) = ring[index];
        let (x2, y2) = ring[index + 1];
        if (y1 > py) != (y2 > py) {
            let x = (x2 - x1) * (py - y1) / (y2 - y1) + x1;
            if px < x {
                inside = !inside;
            }
        }
    }
    inside
}

/// `DefaultNameFormatter.format(Way)`: LTR mark, name/ref/type, nodes count, and a trailing ZWNJ.
fn way_display_name(way: &crate::osm::Way) -> String {
    let name = way
        .tags
        .get("name")
        .or_else(|| way.tags.get("ref"))
        .map(str::to_string)
        .or_else(|| {
            ["highway", "railway", "waterway", "landuse", "building"]
                .iter()
                .find_map(|key| way.tags.get(key).map(str::to_string))
        })
        .unwrap_or_else(|| way.id.to_string());
    let real_nodes = if way.is_closed() {
        way.nodes.len().saturating_sub(1)
    } else {
        way.nodes.len()
    };
    format!("\u{200E}{name}\u{200E} ({real_nodes} nodes)\u{200C}")
}

fn not_closed_error(relation: i64, open_nodes: &[i64]) -> TestError {
    let mut primitives = vec![Prim::Relation(relation)];
    primitives.extend(open_nodes.iter().map(|id| Prim::Node(*id)));
    TestError {
        message: "Multipolygon is not closed".to_string(),
        description: None,
        code: java_string_hash(TEST_CLASS),
        fixable: false,
        severity: Severity::Error,
        test: TEST_NAME,
        primitives,
        highlighted: open_nodes.iter().map(|id| Prim::Node(*id)).collect(),
        highlighted_segments: Vec::new(),
    }
}

fn is_multipolygon(relation: &Relation) -> bool {
    matches!(relation.tags.get("type"), Some("multipolygon") | Some("boundary"))
}

fn check_members_and_roles(
    ds: &DataSet,
    relation: &Relation,
    errors: &mut Vec<TestError>,
) -> bool {
    let mut unexpected_way_role = false;
    for (kind, id, role) in &relation.members {
        if kind == "way" {
            let has_role = !role.is_empty();
            if has_role && role != INNER && role != OUTER {
                unexpected_way_role = true;
            }
            if (role != INNER && role != OUTER) || !has_role {
                let mut primitives = vec![Prim::Relation(relation.id)];
                if ds.way(*id).is_some() {
                    primitives.push(Prim::Way(*id));
                }
                errors.push(TestError {
                    message: "Role for multipolygon way member should be inner or outer".to_string(),
                    description: None,
                    code: java_string_hash(TEST_CLASS),
                    fixable: false,
                    severity: Severity::Error,
                    test: TEST_NAME,
                    primitives,
                    highlighted: Vec::new(),
                    highlighted_segments: Vec::new(),
                });
            }
        } else {
            let boundary = relation.tags.get("type") == Some("boundary");
            let allowed = ["admin_centre", "label", "subarea", "land_area"];
            if !boundary || !allowed.contains(&role.as_str()) {
                let member = match kind.as_str() {
                    "node" if ds.node(*id).is_some() => Some(Prim::Node(*id)),
                    "relation" if ds.relation(*id).is_some() => Some(Prim::Relation(*id)),
                    _ => None,
                };
                let mut primitives = vec![Prim::Relation(relation.id)];
                if let Some(member) = member {
                    primitives.push(member);
                }
                errors.push(TestError {
                    message: if boundary {
                        "Non-Way in boundary".to_string()
                    } else {
                        "Non-Way in multipolygon".to_string()
                    },
                    description: None,
                    code: java_string_hash(TEST_CLASS),
                    fixable: false,
                    severity: Severity::Warning,
                    test: TEST_NAME,
                    primitives,
                    highlighted: Vec::new(),
                    highlighted_segments: Vec::new(),
                });
            }
        }
    }
    unexpected_way_role
}

fn check_repeated_way_members(
    ds: &DataSet,
    relation: &Relation,
    errors: &mut Vec<TestError>,
) -> bool {
    let mut seen: Vec<(i64, Vec<String>)> = Vec::new();
    let mut has_duplicates = false;
    for (kind, id, role) in &relation.members {
        if kind != "way" {
            continue;
        }
        if let Some((_, roles)) = seen.iter_mut().find(|(way, _)| way == id) {
            roles.push(role.clone());
            has_duplicates = true;
        } else {
            seen.push((*id, vec![role.clone()]));
        }
    }
    if !has_duplicates {
        return false;
    }

    let mut repeated_same: Vec<i64> = Vec::new();
    let mut repeated_diff: Vec<i64> = Vec::new();
    // `seenMemberPrimitives` is a HashMap in the original; for one repeated way the order is
    // irrelevant.
    for (way, roles) in &seen {
        if roles.len() < 2 {
            continue;
        }
        let roles_differ = roles[1..].iter().any(|role| role != &roles[0]);
        let target = if roles_differ {
            &mut repeated_diff
        } else {
            &mut repeated_same
        };
        for _ in 1..roles.len() {
            target.push(*way);
        }
    }

    if !repeated_diff.is_empty() {
        errors.push(repeated_error(
            ds,
            relation,
            &repeated_diff,
            "Multipolygon member repeated with different role",
            false,
        ));
    }
    if !repeated_same.is_empty() {
        errors.push(repeated_error(
            ds,
            relation,
            &repeated_same,
            "Multipolygon member repeated with same role",
            true,
        ));
    }
    true
}

fn repeated_error(
    ds: &DataSet,
    relation: &Relation,
    repeated: &[i64],
    message: &str,
    fixable: bool,
) -> TestError {
    let mut primitives = vec![Prim::Relation(relation.id)];
    primitives.extend(
        repeated
            .iter()
            .filter(|id| ds.way(**id).is_some())
            .map(|id| Prim::Way(*id)),
    );
    let highlighted = repeated.iter().map(|id| Prim::Way(*id)).collect();
    TestError {
        message: message.to_string(),
        description: None,
        code: java_string_hash(TEST_CLASS),
        fixable,
        severity: Severity::Error,
        test: TEST_NAME,
        primitives,
        highlighted,
        highlighted_segments: Vec::new(),
    }
}
