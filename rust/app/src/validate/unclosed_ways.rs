//! Port of `org.openstreetmap.josm.data.validation.tests.UnclosedWays`.
//!
//! Visits each way and reports the first tag that implies an area but whose way is not closed.
//! The checks, their codes, ignored/special values, and severity rules are copied from the
//! original table so the produced errors match.

use crate::osm::{DataSet, Way};
use crate::validate::{Prim, Severity, TestError, osm_boolean};

const TEST_CLASS: &str = "org.openstreetmap.josm.data.validation.tests.UnclosedWays";
const TEST_NAME: &str = "Unclosed Ways";

struct Check {
    #[allow(dead_code)]
    code: i32,
    key: &'static str,
    message: &'static str,
    special: &'static [&'static str],
    /// `true`: special values are ignored; `false`: only special values are considered.
    ignore: bool,
    boolean: bool,
}

const CHECKS: &[Check] = &[
    Check {
        code: 1101,
        key: "natural",
        message: "natural type {0}",
        special: &[
            "arete",
            "bay",
            "cave",
            "cliff",
            "coastline",
            "earth_bank",
            "gorge",
            "gully",
            "mountain_range",
            "peak",
            "ridge",
            "saddle",
            "strait",
            "tree",
            "tree_row",
            "valley",
            "volcano",
        ],
        ignore: true,
        boolean: false,
    },
    Check {
        code: 1102,
        key: "landuse",
        message: "landuse type {0}",
        special: &[],
        ignore: true,
        boolean: false,
    },
    Check {
        code: 1103,
        key: "amenity",
        message: "amenity type {0}",
        special: &["bench", "bicycle_parking", "weighbridge"],
        ignore: true,
        boolean: false,
    },
    Check {
        code: 1104,
        key: "sport",
        message: "sport type {0}",
        special: &[
            "water_slide",
            "climbing",
            "skiing",
            "toboggan",
            "bobsleigh",
            "karting",
            "motor",
            "motocross",
            "cycling",
            "running",
        ],
        ignore: true,
        boolean: false,
    },
    Check {
        code: 1105,
        key: "tourism",
        message: "tourism type {0}",
        special: &["attraction", "artwork"],
        ignore: true,
        boolean: false,
    },
    Check {
        code: 1106,
        key: "shop",
        message: "shop type {0}",
        special: &[],
        ignore: true,
        boolean: false,
    },
    Check {
        code: 1107,
        key: "leisure",
        message: "leisure type {0}",
        special: &["track", "slipway", "barefoot"],
        ignore: true,
        boolean: false,
    },
    Check {
        code: 1108,
        key: "waterway",
        message: "waterway type {0}",
        special: &["riverbank"],
        ignore: false,
        boolean: false,
    },
    Check {
        code: 1109,
        key: "boundary",
        message: "boundary type {0}",
        special: &[],
        ignore: true,
        boolean: false,
    },
    Check {
        code: 1110,
        key: "area:highway",
        message: "area:highway type {0}",
        special: &[],
        ignore: true,
        boolean: false,
    },
    Check {
        code: 1111,
        key: "place",
        message: "place type {0}",
        special: &[],
        ignore: true,
        boolean: false,
    },
    Check {
        code: 1120,
        key: "building",
        message: "building",
        special: &[],
        ignore: true,
        boolean: true,
    },
    Check {
        code: 1130,
        key: "area",
        message: "area",
        special: &[],
        ignore: true,
        boolean: true,
    },
];

pub fn run(ds: &DataSet) -> Vec<TestError> {
    let mut errors = Vec::new();
    for way in &ds.ways {
        if way.is_area() {
            continue;
        }
        for check in CHECKS {
            if check.key == "boundary" && is_multipolygon_member(ds, way.id) {
                break;
            }
            if let Some(error) = check_error(way, check) {
                errors.push(error);
                break;
            }
        }
    }
    errors
}

fn check_error(way: &Way, check: &Check) -> Option<TestError> {
    let value = way.tags.get(check.key)?;
    let erroneous = if check.boolean {
        // `btest != null && btest` or `btest == null` (any non-boolean value counts too).
        osm_boolean(value) != Some(false)
    } else if check.ignore {
        !check.special.contains(&value)
    } else {
        check.special.contains(&value)
    };
    if !erroneous {
        return None;
    }
    let severity = if (check.ignore && !check.special.is_empty()) || check.key == "boundary" {
        Severity::Warning
    } else {
        Severity::Error
    };
    let description = if check.message.contains("{0}") {
        check.message.replace("{0}", value)
    } else {
        check.message.to_string()
    };
    let highlight = way
        .nodes
        .first()
        .zip(way.nodes.last())
        .into_iter()
        .flat_map(|(first, last)| [Prim::Node(*first), Prim::Node(*last)])
        .collect();
    Some(TestError {
        message: "Unclosed way".to_string(),
        description: Some(description),
        code: crate::validate::java_string_hash(TEST_CLASS),
        fixable: false,
        fix: None,
        severity,
        test: TEST_NAME,
        primitives: vec![Prim::Way(way.id)],
        highlighted: highlight,
        highlighted_segments: Vec::new(),
    })
}

/// The original skips `boundary` checks for members of a multipolygon relation.
fn is_multipolygon_member(ds: &DataSet, way_id: i64) -> bool {
    ds.relations.iter().any(|relation| {
        relation.tags.get("type") == Some("multipolygon")
            && relation
                .members
                .iter()
                .any(|(kind, id, _)| kind == "way" && *id == way_id)
    })
}
