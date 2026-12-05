//! The subset of `MapCSSTagChecker`'s `combinations.mapcss` rules the headless validator
//! needs: the "incomplete object: only …" checks (single tags and the two-tag pairs) and the
//! "{tag} without {key}" checks.
//!
//! The full MapCSS engine (`gui/mappaint/mapcss`) is a later wave. These rules use the same
//! tag names and the same `number_of_tags()` / key-presence conditions, so the errors they
//! produce have the original's message, description, severity, tester name and unique code.

use crate::osm::{DataSet, Tags};
use crate::validate::{java_string_hash, Prim, Severity, TestError};

const TEST_CLASS: &str =
    "org.openstreetmap.josm.data.validation.tests.MapCSSTagChecker$MapCSSTagCheckerAndRule";
const TEST_NAME: &str = "Tag checker (MapCSS based)";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Node,
    Way,
    Relation { multipolygon: bool },
}

enum Base {
    Any,
    Node,
    Way,
    Relation,
    Area,
}

struct WithoutRule {
    base: Base,
    key: &'static str,
    value: Option<&'static str>,
    missing: &'static str,
    also_missing: &'static [&'static str],
    /// A key namespace that must be absent entirely (`[!/^ns:?/]`).
    absent_namespace: Option<&'static str>,
    /// Conditions of the form `[key!=value]`: none may match.
    not_equal: &'static [(&'static str, &'static str)],
    /// `area[..][/^(building|building:part)$/]`: require one of those keys.
    area_building_only: bool,
    /// `missing` is a complete tag/description (`railway=switch`) rather than a key to require.
    missing_is_tag: bool,
    /// Use `{0.key}` (key only) in the description even when `value` is set.
    use_key_only: bool,
    /// Extra text appended after the missing key in the description.
    extra: Option<&'static str>,
    severity: Severity,
}

/// The `{tag} without {key}` rules of `combinations.mapcss`, in source order.
const WITHOUT_RULES: &[WithoutRule] = &[
    WithoutRule { base: Base::Way, key: "railway", value: Some("construction"), missing: "construction", also_missing: &["construction:railway"], absent_namespace: None, extra: None , not_equal: &[], area_building_only: false, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Way, key: "highway", value: Some("construction"), missing: "construction", also_missing: &["construction:highway"], absent_namespace: None, extra: None , not_equal: &[], area_building_only: false, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Area, key: "building", value: Some("construction"), missing: "construction", also_missing: &["construction:building"], absent_namespace: None, extra: None , not_equal: &[], area_building_only: false, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Area, key: "landuse", value: Some("construction"), missing: "construction", also_missing: &["construction:landuse"], absent_namespace: None, extra: None , not_equal: &[], area_building_only: false, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Node, key: "traffic_sign", value: Some("maxspeed"), missing: "maxspeed", also_missing: &[], absent_namespace: Some("maxspeed"), extra: None , not_equal: &[], area_building_only: false, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Any, key: "actuator", value: Some("manual"), missing: "handle", also_missing: &[], absent_namespace: None, extra: None , not_equal: &[], area_building_only: false, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Any, key: "mechanical_driver", value: Some("manual"), missing: "handle", also_missing: &[], absent_namespace: None, extra: None , not_equal: &[], area_building_only: false, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Node, key: "emergency", value: Some("fire_hydrant"), missing: "fire_hydrant:type", also_missing: &[], absent_namespace: None, extra: None , not_equal: &[], area_building_only: false, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Way, key: "boundary", value: Some("administrative"), missing: "admin_level", also_missing: &[], absent_namespace: None, extra: None , not_equal: &[], area_building_only: false, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Relation, key: "boundary", value: Some("administrative"), missing: "admin_level", also_missing: &[], absent_namespace: None, extra: None , not_equal: &[], area_building_only: false, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Relation, key: "route", value: Some("bicycle"), missing: "network", also_missing: &["type"], absent_namespace: None, extra: None , not_equal: &[], area_building_only: false, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Relation, key: "route", value: Some("hiking"), missing: "network", also_missing: &["type"], absent_namespace: None, extra: None , not_equal: &[], area_building_only: false, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Relation, key: "route", value: Some("foot"), missing: "network", also_missing: &["type"], absent_namespace: None, extra: None , not_equal: &[], area_building_only: false, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Relation, key: "route", value: Some("horse"), missing: "network", also_missing: &["type"], absent_namespace: None, extra: None , not_equal: &[], area_building_only: false, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Relation, key: "route", value: Some("piste"), missing: "piste:type", also_missing: &["type"], absent_namespace: None, extra: None , not_equal: &[], area_building_only: false, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Relation, key: "route", value: Some("ski"), missing: "piste:type", also_missing: &["type"], absent_namespace: None, extra: None , not_equal: &[], area_building_only: false, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Any, key: "tourism", value: Some("information"), missing: "information", also_missing: &[], absent_namespace: None, extra: None , not_equal: &[], area_building_only: false, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Any, key: "leisure", value: Some("pitch"), missing: "sport", also_missing: &[], absent_namespace: None, extra: None , not_equal: &[], area_building_only: false, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Any, key: "aeroway", value: Some("terminal"), missing: "building", also_missing: &[], absent_namespace: None, extra: None , not_equal: &[], area_building_only: false, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Any, key: "office", value: Some("government"), missing: "government", also_missing: &[], absent_namespace: None, extra: None , not_equal: &[], area_building_only: false, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Any, key: "power", value: Some("generator"), missing: "generator:source", also_missing: &[], absent_namespace: None, extra: None , not_equal: &[], area_building_only: false, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Any, key: "amenity", value: Some("social_facility"), missing: "social_facility", also_missing: &[], absent_namespace: None, extra: None , not_equal: &[], area_building_only: false, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Any, key: "amenity", value: Some("place_of_worship"), missing: "religion", also_missing: &[], absent_namespace: None, extra: None , not_equal: &[], area_building_only: false, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Any, key: "man_made", value: Some("tower"), missing: "tower:type", also_missing: &[], absent_namespace: None, extra: None , not_equal: &[], area_building_only: false, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Any, key: "source:maxspeed", value: None, missing: "maxspeed", also_missing: &[], absent_namespace: Some("maxspeed"), extra: Some(" or maxspeed:*") , not_equal: &[], area_building_only: false, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Node, key: "voltage:primary", value: None, missing: "transformer", also_missing: &[], not_equal: &[], absent_namespace: None, area_building_only: false, extra: None, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Node, key: "voltage:secondary", value: None, missing: "transformer", also_missing: &[], not_equal: &[], absent_namespace: None, area_building_only: false, extra: None, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Node, key: "voltage:tertiary", value: None, missing: "transformer", also_missing: &[], not_equal: &[], absent_namespace: None, area_building_only: false, extra: None, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Way, key: "junction", value: None, missing: "highway", also_missing: &["area:highway"], not_equal: &[("junction", "yes")], absent_namespace: None, area_building_only: false, extra: None, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Way, key: "living_street", value: None, missing: "highway", also_missing: &[], not_equal: &[], absent_namespace: None, area_building_only: false, extra: None, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Way, key: "maintenance", value: None, missing: "highway", also_missing: &[], not_equal: &[], absent_namespace: None, area_building_only: false, extra: None, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Way, key: "median", value: None, missing: "highway", also_missing: &[], not_equal: &[], absent_namespace: None, area_building_only: false, extra: None, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Way, key: "motorroad", value: None, missing: "highway", also_missing: &[], not_equal: &[], absent_namespace: None, area_building_only: false, extra: None, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Node, key: "ntd_id", value: None, missing: "highway", also_missing: &[], not_equal: &[], absent_namespace: None, area_building_only: false, extra: None, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Way, key: "sac_scale", value: None, missing: "highway", also_missing: &[], not_equal: &[], absent_namespace: None, area_building_only: false, extra: None, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Way, key: "sidewalk", value: None, missing: "highway", also_missing: &[], not_equal: &[], absent_namespace: None, area_building_only: false, extra: None, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Way, key: "step_count", value: None, missing: "highway", also_missing: &[], not_equal: &[("man_made", "tower")], absent_namespace: None, area_building_only: false, extra: None, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Way, key: "tracktype", value: None, missing: "highway", also_missing: &[], not_equal: &[], absent_namespace: None, area_building_only: false, extra: None, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Way, key: "trail_visibility", value: None, missing: "highway", also_missing: &[], not_equal: &[], absent_namespace: None, area_building_only: false, extra: None, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Way, key: "trolley_wire", value: None, missing: "highway", also_missing: &[], not_equal: &[], absent_namespace: None, area_building_only: false, extra: None, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Way, key: "zip_left", value: None, missing: "highway", also_missing: &[], not_equal: &[], absent_namespace: None, area_building_only: false, extra: None, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Way, key: "zip_right", value: None, missing: "highway", also_missing: &[], not_equal: &[], absent_namespace: None, area_building_only: false, extra: None, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Way, key: "detail", value: None, missing: "railway", also_missing: &[], not_equal: &[("route", "railway")], absent_namespace: None, area_building_only: false, extra: None, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Way, key: "eddy_current_brake", value: None, missing: "railway", also_missing: &[], not_equal: &[("route", "railway")], absent_namespace: None, area_building_only: false, extra: None, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Way, key: "electrified", value: None, missing: "railway", also_missing: &["highway"], not_equal: &[("route", "railway")], absent_namespace: None, area_building_only: false, extra: None, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Way, key: "etcs", value: None, missing: "railway", also_missing: &[], not_equal: &[("route", "railway")], absent_namespace: None, area_building_only: false, extra: None, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Way, key: "gauge", value: None, missing: "railway", also_missing: &[], not_equal: &[("route", "railway")], absent_namespace: None, area_building_only: false, extra: None, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Way, key: "grade_of_track", value: None, missing: "railway", also_missing: &[], not_equal: &[("route", "railway")], absent_namespace: None, area_building_only: false, extra: None, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Way, key: "kursbuchstrecke", value: None, missing: "railway", also_missing: &[], not_equal: &[("route", "railway")], absent_namespace: None, area_building_only: false, extra: None, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Way, key: "lzb", value: None, missing: "railway", also_missing: &[], not_equal: &[("route", "railway")], absent_namespace: None, area_building_only: false, extra: None, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Way, key: "old_railway_operator", value: None, missing: "railway", also_missing: &[], not_equal: &[("route", "railway")], absent_namespace: None, area_building_only: false, extra: None, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Way, key: "operating_procedure", value: None, missing: "railway", also_missing: &[], not_equal: &[("route", "railway")], absent_namespace: None, area_building_only: false, extra: None, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Way, key: "pzb", value: None, missing: "railway", also_missing: &[], not_equal: &[("route", "railway")], absent_namespace: None, area_building_only: false, extra: None, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Way, key: "structure_gauge", value: None, missing: "railway", also_missing: &[], not_equal: &[("route", "railway")], absent_namespace: None, area_building_only: false, extra: None, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Way, key: "tilting_technology", value: None, missing: "railway", also_missing: &[], not_equal: &[("route", "railway")], absent_namespace: None, area_building_only: false, extra: None, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Way, key: "track_class", value: None, missing: "railway", also_missing: &[], not_equal: &[("route", "railway")], absent_namespace: None, area_building_only: false, extra: None, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Way, key: "tracks", value: None, missing: "railway", also_missing: &[], not_equal: &[("route", "railway")], absent_namespace: None, area_building_only: false, extra: None, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Way, key: "traffic_mode", value: None, missing: "railway", also_missing: &[], not_equal: &[("route", "railway")], absent_namespace: None, area_building_only: false, extra: None, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Way, key: "workrules", value: None, missing: "railway", also_missing: &[], not_equal: &[("route", "railway")], absent_namespace: None, area_building_only: false, extra: None, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Way, key: "length_unit", value: None, missing: "waterway", also_missing: &[], not_equal: &[], absent_namespace: None, area_building_only: false, extra: None, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Way, key: "canal", value: None, missing: "waterway", also_missing: &[], not_equal: &[], absent_namespace: None, area_building_only: false, extra: None, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Way, key: "have_riverbank", value: None, missing: "waterway", also_missing: &[], not_equal: &[], absent_namespace: None, area_building_only: false, extra: None, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Area, key: "min_height", value: None, missing: "height", also_missing: &[], not_equal: &[], absent_namespace: None, area_building_only: true, extra: None, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Area, key: "building:min_level", value: None, missing: "building:levels", also_missing: &[], not_equal: &[], absent_namespace: None, area_building_only: true, extra: None, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Any, key: "border_type", value: None, missing: "boundary", also_missing: &[], not_equal: &[], absent_namespace: None, area_building_only: false, extra: None, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Any, key: "piste:difficulty", value: None, missing: "piste:type", also_missing: &[], not_equal: &[], absent_namespace: None, area_building_only: false, extra: None, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Any, key: "place", value: None, missing: "name", also_missing: &[], not_equal: &[("place", "islet"), ("place", "plot"), ("noname", "yes")], absent_namespace: None, area_building_only: false, extra: None, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Any, key: "transformer", value: None, missing: "power", also_missing: &[], not_equal: &[], absent_namespace: None, area_building_only: false, extra: None, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Any, key: "source:date", value: None, missing: "source", also_missing: &[], not_equal: &[], absent_namespace: None, area_building_only: false, extra: None, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Any, key: "source:name", value: None, missing: "name", also_missing: &[], not_equal: &[("noname", "yes")], absent_namespace: None, area_building_only: false, extra: None, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Any, key: "source:maxspeed:forward", value: None, missing: "maxspeed:forward", also_missing: &["maxspeed"], not_equal: &[], absent_namespace: None, area_building_only: false, extra: None, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Any, key: "source:maxspeed:backward", value: None, missing: "maxspeed:backward", also_missing: &["maxspeed"], not_equal: &[], absent_namespace: None, area_building_only: false, extra: None, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Any, key: "source:building", value: None, missing: "building", also_missing: &[], not_equal: &[], absent_namespace: None, area_building_only: false, extra: None, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Any, key: "source:ref", value: None, missing: "ref", also_missing: &[], not_equal: &[("noref", "yes")], absent_namespace: None, area_building_only: false, extra: None, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Any, key: "source:population", value: None, missing: "population", also_missing: &[], not_equal: &[], absent_namespace: None, area_building_only: false, extra: None, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Any, key: "source:postal_code", value: None, missing: "postal_code", also_missing: &[], not_equal: &[], absent_namespace: None, area_building_only: false, extra: None, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Any, key: "source:ele", value: None, missing: "ele", also_missing: &[], not_equal: &[], absent_namespace: None, area_building_only: false, extra: None, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Any, key: "source:ref:INSEE", value: None, missing: "ref:INSEE", also_missing: &[], not_equal: &[], absent_namespace: None, area_building_only: false, extra: None, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Any, key: "source:lit", value: None, missing: "lit", also_missing: &[], not_equal: &[], absent_namespace: None, area_building_only: false, extra: None, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Any, key: "source:hgv", value: None, missing: "hgv", also_missing: &[], not_equal: &[], absent_namespace: None, area_building_only: false, extra: None, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Any, key: "source:highway", value: None, missing: "highway", also_missing: &[], not_equal: &[], absent_namespace: None, area_building_only: false, extra: None, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Any, key: "source:maxaxleload", value: None, missing: "maxaxleload", also_missing: &[], not_equal: &[], absent_namespace: None, area_building_only: false, extra: None, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Any, key: "source:surface", value: None, missing: "surface", also_missing: &[], not_equal: &[], absent_namespace: None, area_building_only: false, extra: None, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Any, key: "source:bridge", value: None, missing: "bridge", also_missing: &[], not_equal: &[], absent_namespace: None, area_building_only: false, extra: None, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Any, key: "source:old_name", value: None, missing: "old_name", also_missing: &[], not_equal: &[], absent_namespace: None, area_building_only: false, extra: None, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Any, key: "source:bicycle", value: None, missing: "bicycle", also_missing: &[], not_equal: &[], absent_namespace: None, area_building_only: false, extra: None, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Any, key: "source:designation", value: None, missing: "designation", also_missing: &[], not_equal: &[], absent_namespace: None, area_building_only: false, extra: None, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Any, key: "source:height", value: None, missing: "height", also_missing: &[], not_equal: &[], absent_namespace: None, area_building_only: false, extra: None, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Any, key: "source:lanes", value: None, missing: "lanes", also_missing: &[], not_equal: &[], absent_namespace: None, area_building_only: false, extra: None, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Any, key: "source:postcode", value: None, missing: "addr:postcode", also_missing: &[], not_equal: &[], absent_namespace: None, area_building_only: false, extra: None, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Any, key: "source:housenumber", value: None, missing: "addr:housenumber", also_missing: &[], not_equal: &[], absent_namespace: None, area_building_only: false, extra: None, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Any, key: "source:addr:postcode", value: None, missing: "addr:postcode", also_missing: &[], not_equal: &[], absent_namespace: None, area_building_only: false, extra: None, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Any, key: "source:addr:housenumber", value: None, missing: "addr:housenumber", also_missing: &[], not_equal: &[], absent_namespace: None, area_building_only: false, extra: None, severity: Severity::Warning , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Any, key: "leaf_type", value: None, missing: "leaf_cycle", also_missing: &[], not_equal: &[], absent_namespace: None, area_building_only: false, extra: None, severity: Severity::Other , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Any, key: "leaf_cycle", value: None, missing: "leaf_type", also_missing: &[], not_equal: &[], absent_namespace: None, area_building_only: false, extra: None, severity: Severity::Other , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Way, key: "lanes:forward", value: None, missing: "lanes:backward", also_missing: &[], not_equal: &[("oneway", "yes"), ("oneway", "-1")], absent_namespace: None, area_building_only: false, extra: None, severity: Severity::Other , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Way, key: "lanes:backward", value: None, missing: "lanes:forward", also_missing: &[], not_equal: &[("oneway", "yes"), ("oneway", "-1")], absent_namespace: None, area_building_only: false, extra: None, severity: Severity::Other , missing_is_tag: false, use_key_only: false },
    WithoutRule { base: Base::Node, key: "railway:switch", value: None, missing: "railway=switch", also_missing: &[], not_equal: &[("railway", "switch")], absent_namespace: None, area_building_only: false, missing_is_tag: true, use_key_only: true, extra: None, severity: Severity::Warning },
    WithoutRule { base: Base::Any, key: "generator:source", value: None, missing: "power=generator", also_missing: &[], not_equal: &[("power", "generator")], absent_namespace: None, area_building_only: false, missing_is_tag: true, use_key_only: true, extra: None, severity: Severity::Warning },
    WithoutRule { base: Base::Any, key: "generator:method", value: None, missing: "power=generator", also_missing: &[], not_equal: &[("power", "generator")], absent_namespace: None, area_building_only: false, missing_is_tag: true, use_key_only: true, extra: None, severity: Severity::Warning },
    WithoutRule { base: Base::Any, key: "generator:type", value: None, missing: "power=generator", also_missing: &[], not_equal: &[("power", "generator")], absent_namespace: None, area_building_only: false, missing_is_tag: true, use_key_only: true, extra: None, severity: Severity::Warning },
    WithoutRule { base: Base::Node, key: "fire_hydrant:type", value: None, missing: "emergency=fire_hydrant", also_missing: &[], not_equal: &[("emergency", "fire_hydrant"), ("disused:emergency", "fire_hydrant")], absent_namespace: None, area_building_only: false, missing_is_tag: true, use_key_only: true, extra: None, severity: Severity::Warning },
    WithoutRule { base: Base::Node, key: "manhole", value: None, missing: "man_made=manhole", also_missing: &[], not_equal: &[("man_made", "manhole")], absent_namespace: None, area_building_only: false, missing_is_tag: true, use_key_only: true, extra: None, severity: Severity::Warning },
    WithoutRule { base: Base::Way, key: "fence_type", value: None, missing: "barrier=fence", also_missing: &[], not_equal: &[("barrier", "fence")], absent_namespace: None, area_building_only: false, missing_is_tag: true, use_key_only: true, extra: None, severity: Severity::Warning },
    WithoutRule { base: Base::Any, key: "recycling_type", value: None, missing: "amenity=recycling", also_missing: &[], not_equal: &[("amenity", "recycling")], absent_namespace: None, area_building_only: false, missing_is_tag: true, use_key_only: true, extra: None, severity: Severity::Warning },
    WithoutRule { base: Base::Any, key: "information", value: None, missing: "tourism=information", also_missing: &[], not_equal: &[("tourism", "information")], absent_namespace: None, area_building_only: false, missing_is_tag: true, use_key_only: true, extra: None, severity: Severity::Warning },
    WithoutRule { base: Base::Node, key: "board_type", value: None, missing: "information=board", also_missing: &[], not_equal: &[("information", "board")], absent_namespace: None, area_building_only: false, missing_is_tag: true, use_key_only: true, extra: None, severity: Severity::Warning },
    WithoutRule { base: Base::Any, key: "shelter_type", value: None, missing: "amenity=shelter", also_missing: &[], not_equal: &[("amenity", "shelter")], absent_namespace: None, area_building_only: false, missing_is_tag: true, use_key_only: true, extra: None, severity: Severity::Warning },
    WithoutRule { base: Base::Node, key: "lamp_type", value: None, missing: "highway=street_lamp", also_missing: &[], not_equal: &[("highway", "street_lamp")], absent_namespace: None, area_building_only: false, missing_is_tag: true, use_key_only: true, extra: None, severity: Severity::Warning },
    WithoutRule { base: Base::Node, key: "map_type", value: None, missing: "information=map", also_missing: &[], not_equal: &[("information", "map")], absent_namespace: None, area_building_only: false, missing_is_tag: true, use_key_only: true, extra: None, severity: Severity::Warning },
    WithoutRule { base: Base::Any, key: "archaeological_site", value: None, missing: "historic=archaeological_site", also_missing: &[], not_equal: &[("historic", "archaeological_site")], absent_namespace: None, area_building_only: false, missing_is_tag: true, use_key_only: true, extra: None, severity: Severity::Warning },
    WithoutRule { base: Base::Any, key: "artwork_type", value: None, missing: "tourism=artwork", also_missing: &[], not_equal: &[("tourism", "artwork"), ("exhibit", "artwork")], absent_namespace: None, area_building_only: false, missing_is_tag: true, use_key_only: true, extra: None, severity: Severity::Warning },
    WithoutRule { base: Base::Any, key: "castle_type", value: None, missing: "historic=castle", also_missing: &[], not_equal: &[("historic", "castle")], absent_namespace: None, area_building_only: false, missing_is_tag: true, use_key_only: true, extra: None, severity: Severity::Warning },
    WithoutRule { base: Base::Way, key: "cutline", value: None, missing: "man_made=cutline", also_missing: &[], not_equal: &[("man_made", "cutline")], absent_namespace: None, area_building_only: false, missing_is_tag: true, use_key_only: true, extra: None, severity: Severity::Warning },
    WithoutRule { base: Base::Any, key: "zoo", value: None, missing: "tourism=zoo", also_missing: &[], not_equal: &[("tourism", "zoo")], absent_namespace: None, area_building_only: false, missing_is_tag: true, use_key_only: true, extra: None, severity: Severity::Warning },
    WithoutRule { base: Base::Any, key: "bunker_type", value: None, missing: "military=bunker", also_missing: &[], not_equal: &[("military", "bunker")], absent_namespace: None, area_building_only: false, missing_is_tag: true, use_key_only: true, extra: None, severity: Severity::Warning },
    WithoutRule { base: Base::Any, key: "bridge:movable", value: None, missing: "bridge=movable or man_made=bridge", also_missing: &[], not_equal: &[("bridge", "movable"), ("man_made", "bridge")], absent_namespace: None, area_building_only: false, missing_is_tag: true, use_key_only: true, extra: None, severity: Severity::Warning },
    WithoutRule { base: Base::Any, key: "reservoir_type", value: None, missing: "landuse=reservoir or water=reservoir", also_missing: &[], not_equal: &[("landuse", "reservoir"), ("water", "reservoir")], absent_namespace: None, area_building_only: false, missing_is_tag: true, use_key_only: true, extra: None, severity: Severity::Warning },
    WithoutRule { base: Base::Way, key: "waterway", value: Some("pressurised"), missing: "tunnel=flooded or man_made=pipeline", also_missing: &[], not_equal: &[("tunnel", "flooded"), ("man_made", "pipeline")], absent_namespace: None, area_building_only: false, missing_is_tag: true, use_key_only: true, extra: None, severity: Severity::Warning },
    WithoutRule { base: Base::Way, key: "bridge:structure", value: None, missing: "bridge", also_missing: &[], not_equal: &[("man_made", "bridge")], absent_namespace: None, area_building_only: false, missing_is_tag: false, use_key_only: false, extra: Some(" or man_made=bridge"), severity: Severity::Warning },
    WithoutRule { base: Base::Any, key: "segregated", value: None, missing: "highway", also_missing: &[], not_equal: &[("railway", "crossing")], absent_namespace: None, area_building_only: false, missing_is_tag: false, use_key_only: false, extra: Some(" or railway=crossing"), severity: Severity::Warning },
    WithoutRule { base: Base::Any, key: "building:levels", value: None, missing: "building", also_missing: &["building:part"], not_equal: &[], absent_namespace: None, area_building_only: false, missing_is_tag: false, use_key_only: false, extra: Some(" or building:part"), severity: Severity::Warning },
    WithoutRule { base: Base::Way, key: "usage", value: None, missing: "railway", also_missing: &["waterway", "aerialway"], not_equal: &[("route", "railway"), ("man_made", "pipeline")], absent_namespace: None, area_building_only: false, missing_is_tag: false, use_key_only: false, extra: Some(" or waterway"), severity: Severity::Warning },
];

fn base_matches(base: &Base, kind: Kind) -> bool {
    match base {
        Base::Any => true,
        Base::Node => kind == Kind::Node,
        Base::Way => kind == Kind::Way,
        Base::Relation => matches!(kind, Kind::Relation { .. }),
        Base::Area => kind == Kind::Way || matches!(kind, Kind::Relation { multipolygon: true }),
    }
}

/// `node[x][eval(number_of_tags()) = 1]` / `way[x][…]` as in `combinations.mapcss`.
fn single_tag_rule(kind: Kind, key: &str) -> bool {
    match key {
        "access" | "area" | "lanes" | "layer" | "lit" | "name" | "ref" | "surface" => true,
        "level" => kind == Kind::Way,
        _ => false,
    }
}

pub fn run(ds: &DataSet) -> Vec<TestError> {
    let mut errors = Vec::new();
    for node in &ds.nodes {
        for (message, description, severity, fixable) in descriptions(Kind::Node, &node.tags) {
            errors.push(error(Prim::Node(node.id), message, description, severity, fixable));
        }
    }
    for way in &ds.ways {
        for (message, description, severity, fixable) in descriptions(Kind::Way, &way.tags) {
            errors.push(error(Prim::Way(way.id), message, description, severity, fixable));
        }
    }
    for relation in &ds.relations {
        let multipolygon = relation.tags.get("type") == Some("multipolygon");
        for (message, description, severity, fixable) in descriptions(Kind::Relation { multipolygon }, &relation.tags) {
            errors.push(error(Prim::Relation(relation.id), message, description, severity, fixable));
        }
    }
    errors
}

fn descriptions(kind: Kind, tags: &Tags) -> Vec<(String, Option<String>, Severity, bool)> {
    let mut descriptions = Vec::new();
    for rule in WITHOUT_RULES {
        // `MapCSSTagChecker` asks for Other-severity errors only when `validator.other` is on
        // (default false).
        if rule.severity == Severity::Other {
            continue;
        }
        if !base_matches(&rule.base, kind) {
            continue;
        }
        if !tags.contains_key(rule.key) {
            continue;
        }
        if let Some(value) = rule.value {
            if tags.get(rule.key) != Some(value) {
                continue;
            }
        }
        if !rule.missing_is_tag && tags.contains_key(rule.missing) {
            continue;
        }
        if rule.also_missing.iter().any(|key| tags.contains_key(key)) {
            continue;
        }
        if rule
            .not_equal
            .iter()
            .any(|(key, value)| tags.get(key) == Some(*value))
        {
            continue;
        }
        if rule.area_building_only
            && !(tags.contains_key("building") || tags.contains_key("building:part"))
        {
            continue;
        }
        if let Some(namespace) = rule.absent_namespace {
            let prefix = format!("{namespace}:");
            if tags
                .iter()
                .any(|(key, _)| key == namespace || key.starts_with(&prefix))
            {
                continue;
            }
        }
        let tag = match rule.value {
            Some(value) if !rule.use_key_only => format!("{}={}", rule.key, value),
            _ => rule.key.to_string(),
        };
        descriptions.push((
            "missing tag".to_string(),
            Some(format!("{} without {}{}", tag, rule.missing, rule.extra.unwrap_or(""))),
            rule.severity,
            false,
        ));
    }
    descriptions.extend(unnecessary(tags));
    descriptions.extend(together(kind, tags));
    if let Some(description) = incomplete(kind, tags) {
        descriptions.push(("missing tag".to_string(), Some(description), Severity::Warning, false));
    }
    descriptions.extend(numeric(tags));
    descriptions.extend(deprecated(kind, tags));
    descriptions
}

fn incomplete(kind: Kind, tags: &Tags) -> Option<String> {
    match tags.len() {
        1 => {
            let (key, value) = tags.iter().next().expect("one tag");
            if key == "tourism" && value == "attraction" {
                return Some("incomplete object: only tourism=attraction".to_string());
            }
            if single_tag_rule(kind, key) {
                return Some(format!("incomplete object: only {key}"));
            }
            None
        }
        2 => {
            let has = |key: &str| tags.get(key).is_some();
            if has("name") && has("area") {
                Some("incomplete object: only name and area".to_string())
            } else if has("name") && has("ref") {
                Some("incomplete object: only name and ref".to_string())
            } else if has("name") && tags.get("tourism") == Some("attraction") {
                Some("incomplete object: only name and tourism=attraction".to_string())
            } else {
                None
            }
        }
        _ => None,
    }
}


/// Simple `numeric.mapcss` rules.
fn numeric(tags: &Tags) -> Vec<(String, Option<String>, Severity, bool)> {
    let mut result = Vec::new();
    if tags
        .iter()
        .any(|(key, _)| !key.is_empty() && key.chars().all(|c| c.is_ascii_digit()))
    {
        result.push(("numerical key".to_string(), None, Severity::Warning, false));
    }
    if let Some(layer) = tags.get("layer") {
        if layer.as_bytes().first() == Some(&b'+') && layer.as_bytes().get(1).is_some_and(u8::is_ascii_digit) {
            result.push(("layer value with + sign".to_string(), None, Severity::Warning, true));
        }
        let valid = layer == "0"
            || (layer.len() == 1 && layer.as_bytes()[0].is_ascii_digit() && (b'1'..=b'5').contains(&layer.as_bytes()[0]))
            || (layer.len() == 2
                && matches!(layer.as_bytes()[0], b'-' | b'+')
                && (b'1'..=b'5').contains(&layer.as_bytes()[1]));
        if !valid {
            result.push((
                "layer should be an integer value between -5 and 5".to_string(),
                None,
                Severity::Warning,
                false,
            ));
        }
    }
    if let Some(levels) = tags.get("building:levels") {
        if levels.starts_with('-') {
            result.push(("negative building:levels value".to_string(), None, Severity::Error, false));
        } else if !valid_building_levels(levels) {
            result.push((
                "building:levels should have numbers only with optional .5 increments".to_string(),
                None,
                Severity::Warning,
                false,
            ));
        }
    }
    result
}

fn valid_building_levels(value: &str) -> bool {
    if value.is_empty() {
        return false;
    }
    let (whole, frac) = match value.split_once('.') {
        Some((whole, "5")) => (whole, true),
        Some(_) => return false,
        None => (value, false),
    };
    let _ = frac;
    if whole.is_empty() || !whole.chars().all(|c| c.is_ascii_digit()) {
        return false;
    }
    if whole.len() > 1 && whole.starts_with('0') {
        return false;
    }
    true
}

/// Simple `deprecated.mapcss` rules.
fn deprecated(kind: Kind, tags: &Tags) -> Vec<(String, Option<String>, Severity, bool)> {
    let mut result = Vec::new();
    let add = |result: &mut Vec<(String, Option<String>, Severity, bool)>,
               description: String,
               suggestion: &str,
               fixable: bool| {
        result.push((
            "deprecated tagging".to_string(),
            Some(format!("{description}, use {suggestion} instead")),
            Severity::Warning,
            fixable,
        ));
    };
    match tags.get("barrier") {
        Some("wire_fence") => add(
            &mut result,
            "barrier=wire_fence is deprecated".to_string(),
            "barrier=fence + fence_type=chain_link",
            true,
        ),
        Some("wood_fence") => add(
            &mut result,
            "barrier=wood_fence is deprecated".to_string(),
            "barrier=fence + fence_type=wood",
            true,
        ),
        _ => {}
    }
    if tags.get("highway") == Some("ford") {
        if kind == Kind::Node {
            add(
                &mut result,
                "highway=ford is deprecated".to_string(),
                "ford=yes",
                true,
            );
        } else {
            add(
                &mut result,
                "highway=ford is deprecated".to_string(),
                "highway=* + ford=yes",
                false,
            );
        }
    }
    if kind == Kind::Way && tags.contains_key("class") {
        add(&mut result, "class is deprecated".to_string(), "highway", false);
    }
    for (value, suggestion, fixable) in [
        ("stile", "barrier=stile", true),
        ("incline", "incline", false),
        ("incline_steep", "incline", false),
        ("unsurfaced", "highway=* + surface=unpaved", true),
    ] {
        if tags.get("highway") == Some(value) {
            add(
                &mut result,
                format!("highway={value} is deprecated"),
                suggestion,
                fixable,
            );
        }
    }
    result
}

/// Simple `suspicious tag combination` rules from `combinations.mapcss`.
fn together(kind: Kind, tags: &Tags) -> Vec<(String, Option<String>, Severity, bool)> {
    let mut result = Vec::new();
    let has = |key: &str| tags.contains_key(key);
    if kind == Kind::Way && has("highway") && has("barrier") {
        result.push((
            "suspicious tag combination".to_string(),
            Some("highway together with barrier".to_string()),
            Severity::Warning,
            false,
        ));
    }
    if has("highway") && has("waterway") && !matches!(tags.get("waterway"), Some("dam") | Some("weir")) {
        result.push((
            "suspicious tag combination".to_string(),
            Some("highway together with waterway".to_string()),
            Severity::Warning,
            false,
        ));
    }
    if kind == Kind::Way && has("highway") && has("natural") && tags.get("natural") != Some("ridge") {
        result.push((
            "suspicious tag combination".to_string(),
            Some("highway together with natural".to_string()),
            Severity::Warning,
            false,
        ));
    }
    if has("landuse") && has("building") && tags.get("landuse") != Some("retail") {
        result.push((
            "suspicious tag combination".to_string(),
            Some("landuse together with building".to_string()),
            Severity::Warning,
            false,
        ));
    }
    if tags.get("natural") == Some("water") && tags.get("leisure") == Some("swimming_pool") {
        result.push((
            "suspicious tag combination".to_string(),
            Some("natural water used for swimming pool".to_string()),
            Severity::Warning,
            true,
        ));
    }
    if tags.get("barrier") == Some("kerb") && tags.get("kerb") == Some("no") {
        push_suspicious(&mut result, "barrier=kerb together with kerb=no".to_string());
    }
    if tags.get("man_made") == Some("bridge") && tags.get("bridge") == Some("yes") {
        push_suspicious(&mut result, "man_made=bridge together with bridge=yes".to_string());
    }
    if tags.get("man_made") == Some("tunnel") && tags.get("tunnel") == Some("yes") {
        push_suspicious(&mut result, "man_made=tunnel together with tunnel=yes".to_string());
    }
    if tags.get("amenity") == Some("police") && tags.contains_key("police") {
        push_suspicious(&mut result, "amenity=police together with police".to_string());
    }
    if kind == Kind::Node
        && tags.get("highway") == Some("crossing")
        && tags.get("crossing") == Some("no")
    {
        push_suspicious(&mut result, "highway=crossing together with crossing=no".to_string());
    }
    if kind == Kind::Node
        && tags.get("railway") == Some("crossing")
        && tags.get("crossing") == Some("no")
    {
        push_suspicious(&mut result, "railway=crossing together with crossing=no".to_string());
    }
    if kind == Kind::Way && tags.get("junction") == Some("yes") && tags.contains_key("highway") {
        push_suspicious(&mut result, "junction=yes together with highway".to_string());
    }
    if kind == Kind::Way && tags.contains_key("segregated") && tags.get("bicycle") == Some("no") {
        let value = tags.get("segregated").unwrap_or("");
        push_suspicious(
            &mut result,
            format!("segregated={value} together with bicycle=no"),
        );
    }
    if kind == Kind::Way && tags.contains_key("segregated") && tags.get("foot") == Some("no") {
        let value = tags.get("segregated").unwrap_or("");
        push_suspicious(
            &mut result,
            format!("segregated={value} together with foot=no"),
        );
    }
    if kind == Kind::Way
        && tags.get("man_made") == Some("pipeline")
        && tags.get("tunnel") == Some("flooded")
    {
        push_suspicious(&mut result, "man_made=pipeline together with tunnel=flooded".to_string());
    }
    if tags.get("line_management") == Some("termination")
        && tags.get("location:transition") == Some("yes")
    {
        push_suspicious(&mut result, "line_management=termination together with location:transition=yes".to_string());
    }
    if matches!(kind, Kind::Relation { .. })
        && tags.get("type") == Some("multipolygon")
        && tags.get("area") == Some("no")
    {
        result.push((
            "suspicious tag combination".to_string(),
            Some("type=multipolygon together with area=no".to_string()),
            Severity::Error,
            false,
        ));
    }
    if kind == Kind::Node && tags.contains_key("transformer") && tags.contains_key("voltage") {
        push_suspicious(&mut result, "transformer together with voltage".to_string());
    }
    if kind == Kind::Node && tags.contains_key("marker") && tags.contains_key("cover") {
        push_suspicious(&mut result, "marker together with cover".to_string());
    }
    if tags.contains_key("building:part") && tags.contains_key("building") {
        push_suspicious(&mut result, "building:part together with building".to_string());
    }
    if kind == Kind::Way
        && tags.contains_key("waterway")
        && tags.get("bridge") == Some("yes")
        && tags.get("waterway") != Some("weir")
    {
        push_suspicious(&mut result, "waterway together with bridge=yes".to_string());
    }
    if kind == Kind::Way
        && tags.get("waterway") == Some("weir")
        && tags.get("bridge") == Some("yes")
        && tags.contains_key("highway")
    {
        push_suspicious(&mut result, "waterway=weir together with bridge=yes".to_string());
    }
    if let Some(construction) = tags.get("construction") {
        if ["yes", "minor", "no"].contains(&construction) {
            let desc = |tag: &str| format!("{tag}=construction together with construction={construction}");
            let construction_key = tags.get("highway").is_some_and(|v| v == "construction")
                || tags.get("railway").is_some_and(|v| v == "construction")
                || tags.get("building").is_some_and(|v| v == "construction")
                || tags.get("landuse").is_some_and(|v| v == "construction");
            if construction_key {
                if kind == Kind::Way && tags.get("highway") == Some("construction") {
                    push_suspicious(&mut result, desc("highway"));
                } else if kind == Kind::Way && tags.get("railway") == Some("construction") {
                    push_suspicious(&mut result, desc("railway"));
                } else if tags.get("building") == Some("construction") {
                    push_suspicious(&mut result, desc("building"));
                } else if tags.get("landuse") == Some("construction") {
                    push_suspicious(&mut result, desc("landuse"));
                }
            }
        }
    }
    result
}

fn push_suspicious(
    result: &mut Vec<(String, Option<String>, Severity, bool)>,
    description: String,
) {
    result.push((
        "suspicious tag combination".to_string(),
        Some(description),
        Severity::Warning,
        false,
    ));
}

/// `unnecessary.mapcss`: tags that are meaningless when a companion tag/value is present.
fn unnecessary(tags: &Tags) -> Vec<(String, Option<String>, Severity, bool)> {
    let mut result = Vec::new();
    if tags.contains_key("access") && tags.get("highway") == Some("proposed") {
        result.push(("unnecessary tag".to_string(), Some("access is unnecessary".to_string()), Severity::Warning, true));
    }
    for (key, value, description) in [
        ("bridge", "no", "bridge=no is unnecessary"),
        ("building", "no", "building=no is unnecessary"),
        ("elevation", "0", "elevation=0 is unnecessary"),
        ("layer", "0", "layer=0 is unnecessary"),
    ] {
        if tags.get(key) == Some(value) {
            result.push(("unnecessary tag".to_string(), Some(description.to_string()), Severity::Warning, true));
        }
    }
    result
}

fn error(primitive: Prim, message: String, description: Option<String>, severity: Severity, fixable: bool) -> TestError {
    TestError {
        message,
        description,
        code: java_string_hash(TEST_CLASS),
        fixable,
        severity,
        test: TEST_NAME,
        primitives: vec![primitive],
        highlighted: vec![primitive],
        highlighted_segments: Vec::new(),
    }
}
