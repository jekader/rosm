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

#[derive(Clone, Copy)]
enum Cond {
    Present(&'static str),
    Absent(&'static str),
    Eq(&'static str, &'static str),
    Ne(&'static str, &'static str),
}

struct DeprecatedRule {
    base: Base,
    key: &'static str,
    value: Option<&'static str>,
    key_form: bool,
    conditions: &'static [Cond],
    suggestions: &'static [&'static str],
    fixable: bool,
}

/// Simple `deprecated.mapcss` rules (no regex or child selectors).
const DEPRECATED_RULES: &[DeprecatedRule] = &[
    DeprecatedRule { base: Base::Any, key: "barrier", value: Some("wire_fence"), key_form: false, conditions: &[Cond::Eq("barrier", "wire_fence")], suggestions: &["barrier=fence + fence_type=chain_link"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "barrier", value: Some("wood_fence"), key_form: false, conditions: &[Cond::Eq("barrier", "wood_fence")], suggestions: &["barrier=fence + fence_type=wood"], fixable: true },
    DeprecatedRule { base: Base::Node, key: "highway", value: Some("ford"), key_form: false, conditions: &[Cond::Eq("highway", "ford")], suggestions: &["ford=yes"], fixable: true },
    DeprecatedRule { base: Base::Way, key: "highway", value: Some("ford"), key_form: false, conditions: &[Cond::Eq("highway", "ford")], suggestions: &["highway=* + ford=yes"], fixable: false },
    DeprecatedRule { base: Base::Way, key: "class", value: None, key_form: true, conditions: &[Cond::Present("class")], suggestions: &["highway"], fixable: false },
    DeprecatedRule { base: Base::Any, key: "highway", value: Some("stile"), key_form: false, conditions: &[Cond::Eq("highway", "stile")], suggestions: &["barrier=stile"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "highway", value: Some("incline"), key_form: false, conditions: &[Cond::Eq("highway", "incline")], suggestions: &["incline"], fixable: false },
    DeprecatedRule { base: Base::Any, key: "highway", value: Some("incline_steep"), key_form: false, conditions: &[Cond::Eq("highway", "incline_steep")], suggestions: &["incline"], fixable: false },
    DeprecatedRule { base: Base::Any, key: "highway", value: Some("unsurfaced"), key_form: false, conditions: &[Cond::Eq("highway", "unsurfaced")], suggestions: &["highway=* + surface=unpaved"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "landuse", value: Some("wood"), key_form: false, conditions: &[Cond::Eq("landuse", "wood")], suggestions: &["landuse=forest", "natural=wood"], fixable: false },
    DeprecatedRule { base: Base::Any, key: "natural", value: Some("marsh"), key_form: false, conditions: &[Cond::Eq("natural", "marsh")], suggestions: &["natural=wetland + wetland=marsh"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "landuse", value: Some("reservoir"), key_form: false, conditions: &[Cond::Eq("landuse", "reservoir"), Cond::Eq("reservoir_type", "tailings")], suggestions: &["man_made=tailings_pond"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "landuse", value: Some("reservoir"), key_form: false, conditions: &[Cond::Eq("landuse", "reservoir"), Cond::Eq("reservoir_type", "evaporator")], suggestions: &["basin=evaporation or landuse=salt_pond"], fixable: false },
    DeprecatedRule { base: Base::Any, key: "landuse", value: Some("reservoir"), key_form: false, conditions: &[Cond::Eq("landuse", "reservoir"), Cond::Eq("reservoir_type", "sewage")], suggestions: &["natural=water + water=wastewater or landuse=basin + basin=settling or man_made=basin + basin=settling"], fixable: false },
    DeprecatedRule { base: Base::Any, key: "highway", value: Some("byway"), key_form: false, conditions: &[Cond::Eq("highway", "byway")], suggestions: &[], fixable: false },
    DeprecatedRule { base: Base::Any, key: "power_source", value: None, key_form: true, conditions: &[Cond::Present("power_source")], suggestions: &["generator:source"], fixable: false },
    DeprecatedRule { base: Base::Any, key: "power_rating", value: None, key_form: true, conditions: &[Cond::Present("power_rating")], suggestions: &["generator:output"], fixable: false },
    DeprecatedRule { base: Base::Any, key: "shop", value: Some("antique"), key_form: false, conditions: &[Cond::Eq("shop", "antique")], suggestions: &["shop=antiques"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "shop", value: Some("bags"), key_form: false, conditions: &[Cond::Eq("shop", "bags")], suggestions: &["shop=bag"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "shop", value: Some("fashion"), key_form: false, conditions: &[Cond::Eq("shop", "fashion")], suggestions: &["shop=clothes"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "shop", value: Some("organic"), key_form: false, conditions: &[Cond::Eq("shop", "organic")], suggestions: &["shop=* + organic=yes", "shop=* + organic=only"], fixable: false },
    DeprecatedRule { base: Base::Any, key: "shop", value: Some("pets"), key_form: false, conditions: &[Cond::Eq("shop", "pets")], suggestions: &["shop=pet"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "shop", value: Some("pharmacy"), key_form: false, conditions: &[Cond::Eq("shop", "pharmacy")], suggestions: &["amenity=pharmacy"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "bicycle_parking", value: Some("sheffield"), key_form: false, conditions: &[Cond::Eq("bicycle_parking", "sheffield")], suggestions: &["bicycle_parking=stands"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "amenity", value: Some("emergency_phone"), key_form: false, conditions: &[Cond::Eq("amenity", "emergency_phone")], suggestions: &["emergency=phone"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "sport", value: Some("gaelic_football"), key_form: false, conditions: &[Cond::Eq("sport", "gaelic_football")], suggestions: &["sport=gaelic_games"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "power", value: Some("station"), key_form: false, conditions: &[Cond::Eq("power", "station")], suggestions: &["power=plant", "power=substation"], fixable: false },
    DeprecatedRule { base: Base::Any, key: "power", value: Some("sub_station"), key_form: false, conditions: &[Cond::Eq("power", "sub_station")], suggestions: &["power=substation"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "location", value: Some("rooftop"), key_form: false, conditions: &[Cond::Eq("location", "rooftop")], suggestions: &["location=roof"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "generator:location", value: None, key_form: true, conditions: &[Cond::Present("generator:location")], suggestions: &["location"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "generator:method", value: Some("dam"), key_form: false, conditions: &[Cond::Eq("generator:method", "dam")], suggestions: &["generator:method=water-storage"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "generator:method", value: Some("pumped-storage"), key_form: false, conditions: &[Cond::Eq("generator:method", "pumped-storage")], suggestions: &["generator:method=water-pumped-storage"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "generator:method", value: Some("pumping"), key_form: false, conditions: &[Cond::Eq("generator:method", "pumping")], suggestions: &["generator:method=water-pumped-storage"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "fence_type", value: Some("chain"), key_form: false, conditions: &[Cond::Eq("fence_type", "chain")], suggestions: &["barrier=chain", "barrier=fence + fence_type=chain_link"], fixable: false },
    DeprecatedRule { base: Base::Any, key: "building", value: Some("entrance"), key_form: false, conditions: &[Cond::Eq("building", "entrance")], suggestions: &["entrance"], fixable: false },
    DeprecatedRule { base: Base::Any, key: "board_type", value: Some("board"), key_form: false, conditions: &[Cond::Eq("board_type", "board")], suggestions: &[], fixable: true },
    DeprecatedRule { base: Base::Any, key: "man_made", value: Some("measurement_station"), key_form: false, conditions: &[Cond::Eq("man_made", "measurement_station")], suggestions: &["man_made=monitoring_station"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "measurement", value: Some("water_level"), key_form: false, conditions: &[Cond::Eq("measurement", "water_level")], suggestions: &["monitoring:water_level=yes"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "measurement", value: Some("weather"), key_form: false, conditions: &[Cond::Eq("measurement", "weather")], suggestions: &["monitoring:weather=yes"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "measurement", value: Some("seismic"), key_form: false, conditions: &[Cond::Eq("measurement", "seismic")], suggestions: &["monitoring:seismic_activity=yes"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "monitoring:river_level", value: None, key_form: true, conditions: &[Cond::Present("monitoring:river_level")], suggestions: &["monitoring:water_level"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "stay", value: None, key_form: true, conditions: &[Cond::Present("stay")], suggestions: &["maxstay"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "emergency", value: Some("aed"), key_form: false, conditions: &[Cond::Eq("emergency", "aed")], suggestions: &["emergency=defibrillator"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "wood", value: Some("mixed"), key_form: false, conditions: &[Cond::Eq("wood", "mixed")], suggestions: &["leaf_type=mixed"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "natural", value: Some("land"), key_form: false, conditions: &[Cond::Eq("natural", "land")], suggestions: &[], fixable: false },
    DeprecatedRule { base: Base::Any, key: "bridge", value: Some("causeway"), key_form: false, conditions: &[Cond::Eq("bridge", "causeway")], suggestions: &["ford=yes", "bridge=low_water_crossing", "embankment=yes"], fixable: false },
    DeprecatedRule { base: Base::Any, key: "bridge", value: Some("swing"), key_form: false, conditions: &[Cond::Eq("bridge", "swing")], suggestions: &["bridge:movable=swing", "bridge:structure=simple-suspension"], fixable: false },
    DeprecatedRule { base: Base::Any, key: "bridge", value: Some("suspension"), key_form: false, conditions: &[Cond::Eq("bridge", "suspension")], suggestions: &["bridge=yes + bridge:structure=suspension"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "bridge", value: Some("pontoon"), key_form: false, conditions: &[Cond::Eq("bridge", "pontoon")], suggestions: &["bridge=yes + bridge:structure=floating"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "sport", value: Some("diving"), key_form: false, conditions: &[Cond::Eq("sport", "diving")], suggestions: &["sport=scuba_diving", "sport=cliff_diving"], fixable: false },
    DeprecatedRule { base: Base::Any, key: "parking", value: Some("park_and_ride"), key_form: false, conditions: &[Cond::Eq("parking", "park_and_ride")], suggestions: &["amenity=parking + park_ride=yes"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "waterway", value: Some("water_point"), key_form: false, conditions: &[Cond::Eq("waterway", "water_point")], suggestions: &["amenity=water_point"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "waterway", value: Some("waste_disposal"), key_form: false, conditions: &[Cond::Eq("waterway", "waste_disposal")], suggestions: &["amenity=waste_disposal"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "waterway", value: Some("mooring"), key_form: false, conditions: &[Cond::Eq("waterway", "mooring")], suggestions: &["mooring=yes"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "building:level", value: None, key_form: true, conditions: &[Cond::Present("building:level"), Cond::Absent("building:levels")], suggestions: &["building:levels"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "building:level", value: None, key_form: true, conditions: &[Cond::Present("building:level"), Cond::Present("building:levels")], suggestions: &["building:levels"], fixable: false },
    DeprecatedRule { base: Base::Any, key: "protected_class", value: None, key_form: true, conditions: &[Cond::Present("protected_class")], suggestions: &["protect_class"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "sport", value: Some("skiing"), key_form: false, conditions: &[Cond::Eq("sport", "skiing")], suggestions: &["{0} + {1} + {2}\", \"piste:type=*\", \"piste:difficulty=*\", \"piste:grooming=*"], fixable: false },
    DeprecatedRule { base: Base::Any, key: "waterway", value: Some("wadi"), key_form: false, conditions: &[Cond::Eq("waterway", "wadi")], suggestions: &["{0.key}=* + intermittent=yes", "natural=valley"], fixable: false },
    DeprecatedRule { base: Base::Way, key: "oneway", value: Some("1"), key_form: false, conditions: &[Cond::Eq("oneway", "1")], suggestions: &["oneway=yes"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "drinkable", value: None, key_form: true, conditions: &[Cond::Present("drinkable")], suggestions: &["drinking_water"], fixable: false },
    DeprecatedRule { base: Base::Any, key: "color", value: None, key_form: true, conditions: &[Cond::Present("color"), Cond::Absent("colour")], suggestions: &["colour"], fixable: true },
    DeprecatedRule { base: Base::Area, key: "building:color", value: None, key_form: true, conditions: &[Cond::Present("building:color"), Cond::Absent("building:colour")], suggestions: &["building:colour"], fixable: true },
    DeprecatedRule { base: Base::Area, key: "roof:color", value: None, key_form: true, conditions: &[Cond::Present("roof:color"), Cond::Absent("roof:colour")], suggestions: &["roof:colour"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "color", value: None, key_form: true, conditions: &[Cond::Present("color"), Cond::Present("colour"), Cond::Eq("color", "*colour")], suggestions: &["colour"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "sport", value: Some("hockey"), key_form: false, conditions: &[Cond::Eq("sport", "hockey")], suggestions: &["sport=field_hockey", "sport=ice_hockey"], fixable: false },
    DeprecatedRule { base: Base::Any, key: "kp", value: None, key_form: true, conditions: &[Cond::Present("kp"), Cond::Ne("railway", "milestone")], suggestions: &["distance"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "pk", value: None, key_form: true, conditions: &[Cond::Present("pk"), Cond::Ne("railway", "milestone")], suggestions: &["distance"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "kp", value: None, key_form: true, conditions: &[Cond::Present("kp"), Cond::Eq("railway", "milestone")], suggestions: &["railway:position"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "pk", value: None, key_form: true, conditions: &[Cond::Present("pk"), Cond::Eq("railway", "milestone")], suggestions: &["railway:position"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "distance", value: None, key_form: true, conditions: &[Cond::Present("distance"), Cond::Eq("railway", "milestone")], suggestions: &["railway:position"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "postcode", value: None, key_form: true, conditions: &[Cond::Present("postcode")], suggestions: &["addr:postcode", "postal_code"], fixable: false },
    DeprecatedRule { base: Base::Any, key: "water", value: Some("intermittent"), key_form: false, conditions: &[Cond::Eq("water", "intermittent")], suggestions: &["intermittent=yes"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "landuse", value: Some("farm"), key_form: false, conditions: &[Cond::Eq("landuse", "farm")], suggestions: &["landuse=farmland", "landuse=farmyard"], fixable: false },
    DeprecatedRule { base: Base::Any, key: "landuse", value: Some("conservation"), key_form: false, conditions: &[Cond::Eq("landuse", "conservation")], suggestions: &["boundary=protected_area"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "amenity", value: Some("kiosk"), key_form: false, conditions: &[Cond::Eq("amenity", "kiosk")], suggestions: &["shop=kiosk"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "amenity", value: Some("shop"), key_form: false, conditions: &[Cond::Eq("amenity", "shop")], suggestions: &["shop=*"], fixable: false },
    DeprecatedRule { base: Base::Any, key: "shop", value: Some("fishmonger"), key_form: false, conditions: &[Cond::Eq("shop", "fishmonger")], suggestions: &["shop=seafood"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "shop", value: Some("fish"), key_form: false, conditions: &[Cond::Eq("shop", "fish")], suggestions: &["shop=seafood", "shop=pet", "shop=fishing"], fixable: false },
    DeprecatedRule { base: Base::Any, key: "shop", value: Some("betting"), key_form: false, conditions: &[Cond::Eq("shop", "betting")], suggestions: &["shop=bookmaker", "shop=lottery", "amenity=casino", "leisure=amusement_arcade", "leisure=adult_gaming_centre", "amenity=gambling"], fixable: false },
    DeprecatedRule { base: Base::Any, key: "shop", value: Some("perfume"), key_form: false, conditions: &[Cond::Eq("shop", "perfume")], suggestions: &["shop=perfumery"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "amenity", value: Some("exercise_point"), key_form: false, conditions: &[Cond::Eq("amenity", "exercise_point")], suggestions: &["leisure=fitness_station"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "shop", value: Some("auto_parts"), key_form: false, conditions: &[Cond::Eq("shop", "auto_parts")], suggestions: &["shop=car_parts"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "amenity", value: Some("car_repair"), key_form: false, conditions: &[Cond::Eq("amenity", "car_repair")], suggestions: &["shop=car_repair"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "power", value: Some("cable_distribution_cabinet"), key_form: false, conditions: &[Cond::Eq("power", "cable_distribution_cabinet")], suggestions: &["man_made=street_cabinet + utility=power"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "man_made", value: Some("well"), key_form: false, conditions: &[Cond::Eq("man_made", "well")], suggestions: &["man_made=water_well", "man_made=petroleum_well"], fixable: false },
    DeprecatedRule { base: Base::Any, key: "amenity", value: Some("artwork"), key_form: false, conditions: &[Cond::Eq("amenity", "artwork")], suggestions: &["tourism=artwork"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "amenity", value: Some("community_center"), key_form: false, conditions: &[Cond::Eq("amenity", "community_center")], suggestions: &["amenity=community_centre"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "man_made", value: Some("cut_line"), key_form: false, conditions: &[Cond::Eq("man_made", "cut_line")], suggestions: &["man_made=cutline"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "amenity", value: Some("park"), key_form: false, conditions: &[Cond::Eq("amenity", "park")], suggestions: &["leisure=park"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "amenity", value: Some("hotel"), key_form: false, conditions: &[Cond::Eq("amenity", "hotel")], suggestions: &["tourism=hotel"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "amenity", value: Some("education"), key_form: false, conditions: &[Cond::Eq("amenity", "education")], suggestions: &["amenity=college", "amenity=school", "amenity=university", "landuse=education"], fixable: false },
    DeprecatedRule { base: Base::Any, key: "shop", value: Some("gallery"), key_form: false, conditions: &[Cond::Eq("shop", "gallery")], suggestions: &["shop=art"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "shop", value: Some("glass"), key_form: false, conditions: &[Cond::Eq("shop", "glass")], suggestions: &["shop=glaziery", "craft=glaziery"], fixable: false },
    DeprecatedRule { base: Base::Any, key: "amenity", value: Some("swimming_pool"), key_form: false, conditions: &[Cond::Eq("amenity", "swimming_pool")], suggestions: &["leisure=swimming_pool"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "amenity", value: Some("sauna"), key_form: false, conditions: &[Cond::Eq("amenity", "sauna")], suggestions: &["leisure=sauna"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "sport", value: Some("skating"), key_form: false, conditions: &[Cond::Eq("sport", "skating")], suggestions: &["sport=ice_skating", "sport=roller_skating"], fixable: false },
    DeprecatedRule { base: Base::Any, key: "amenity", value: Some("public_building"), key_form: false, conditions: &[Cond::Eq("amenity", "public_building")], suggestions: &["amenity=townhall", "amenity=community_centre", "amenity=hospital", "leisure=sports_centre", "office=government", "building=hospital", "building=public", "..."], fixable: false },
    DeprecatedRule { base: Base::Any, key: "office", value: Some("administrative"), key_form: false, conditions: &[Cond::Eq("office", "administrative")], suggestions: &["office=government"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "vending", value: Some("news_papers"), key_form: false, conditions: &[Cond::Eq("vending", "news_papers")], suggestions: &["vending=newspapers"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "service", value: Some("drive_through"), key_form: false, conditions: &[Cond::Eq("service", "drive_through")], suggestions: &["service=drive-through"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "name:botanical", value: None, key_form: true, conditions: &[Cond::Present("name:botanical")], suggestions: &["species"], fixable: false },
    DeprecatedRule { base: Base::Area, key: "landuse", value: Some("pond"), key_form: false, conditions: &[Cond::Eq("landuse", "pond")], suggestions: &["natural=water + water=pond"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "vending", value: Some("animal_food"), key_form: false, conditions: &[Cond::Eq("vending", "animal_food")], suggestions: &["vending=animal_feed"], fixable: true },
    DeprecatedRule { base: Base::Node, key: "vending", value: Some("photos"), key_form: false, conditions: &[Cond::Eq("vending", "photos"), Cond::Ne("amenity", "vending_machine")], suggestions: &["amenity=photo_booth"], fixable: false },
    DeprecatedRule { base: Base::Any, key: "amenity", value: Some("advertising"), key_form: false, conditions: &[Cond::Eq("amenity", "advertising"), Cond::Absent("advertising")], suggestions: &["advertising=*"], fixable: false },
    DeprecatedRule { base: Base::Any, key: "amenity", value: Some("advertising"), key_form: false, conditions: &[Cond::Eq("amenity", "advertising"), Cond::Present("advertising")], suggestions: &["advertising=*"], fixable: true },
    DeprecatedRule { base: Base::Node, key: "power", value: Some("transformer"), key_form: false, conditions: &[Cond::Eq("power", "transformer"), Cond::Eq("location", "pole"), Cond::Present("transformer")], suggestions: &[], fixable: true },
    DeprecatedRule { base: Base::Node, key: "power", value: Some("transformer"), key_form: false, conditions: &[Cond::Eq("power", "transformer"), Cond::Eq("location", "pole"), Cond::Absent("transformer")], suggestions: &[], fixable: true },
    DeprecatedRule { base: Base::Way, key: "water", value: Some("tidal"), key_form: false, conditions: &[Cond::Eq("water", "tidal")], suggestions: &["tidal=yes"], fixable: true },
    DeprecatedRule { base: Base::Way, key: "power", value: Some("busbar"), key_form: false, conditions: &[Cond::Eq("power", "busbar")], suggestions: &["power=line + line=busbar"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "building", value: Some("central_office"), key_form: false, conditions: &[Cond::Eq("building", "central_office")], suggestions: &["telecom=exchange"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "telecom", value: Some("central_office"), key_form: false, conditions: &[Cond::Eq("telecom", "central_office")], suggestions: &["telecom=exchange"], fixable: true },
    DeprecatedRule { base: Base::Node, key: "amenity", value: Some("fire_hydrant"), key_form: false, conditions: &[Cond::Eq("amenity", "fire_hydrant")], suggestions: &["emergency=fire_hydrant"], fixable: true },
    DeprecatedRule { base: Base::Node, key: "fire_hydrant:type", value: Some("pond"), key_form: false, conditions: &[Cond::Eq("fire_hydrant:type", "pond")], suggestions: &["water_source=pond"], fixable: true },
    DeprecatedRule { base: Base::Node, key: "fire_hydrant:flow_capacity", value: None, key_form: true, conditions: &[Cond::Present("fire_hydrant:flow_capacity")], suggestions: &["flow_rate"], fixable: false },
    DeprecatedRule { base: Base::Node, key: "emergency", value: Some("fire_hydrant"), key_form: true, conditions: &[Cond::Eq("emergency", "fire_hydrant"), Cond::Eq("in_service", "no")], suggestions: &["disused:emergency=fire_hydrant"], fixable: true },
    DeprecatedRule { base: Base::Node, key: "fire_hydrant:water_source", value: None, key_form: true, conditions: &[Cond::Present("fire_hydrant:water_source")], suggestions: &["water_source"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "natural", value: Some("waterfall"), key_form: false, conditions: &[Cond::Eq("natural", "waterfall")], suggestions: &["waterway=waterfall"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "religion", value: Some("unitarian"), key_form: false, conditions: &[Cond::Eq("religion", "unitarian")], suggestions: &["religion=unitarian_universalist"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "shop", value: Some("shopping_centre"), key_form: false, conditions: &[Cond::Eq("shop", "shopping_centre")], suggestions: &["shop=mall"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "sport", value: Some("football"), key_form: false, conditions: &[Cond::Eq("sport", "football")], suggestions: &["sport=soccer", "sport=american_football", "sport=australian_football", "sport=canadian_football", "sport=rugby_league", "sport=rugby_union", "sport=gaelic_games"], fixable: false },
    DeprecatedRule { base: Base::Any, key: "leisure", value: Some("common"), key_form: false, conditions: &[Cond::Eq("leisure", "common")], suggestions: &["landuse=*", "leisure=*", "designation=common"], fixable: false },
    DeprecatedRule { base: Base::Any, key: "kitchen_hours", value: None, key_form: true, conditions: &[Cond::Present("kitchen_hours")], suggestions: &["opening_hours:kitchen"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "shop", value: Some("money_transfer"), key_form: false, conditions: &[Cond::Eq("shop", "money_transfer")], suggestions: &["amenity=money_transfer"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "contact:google_plus", value: None, key_form: true, conditions: &[Cond::Present("contact:google_plus")], suggestions: &[], fixable: true },
    DeprecatedRule { base: Base::Any, key: "amenity", value: Some("youth_centre"), key_form: false, conditions: &[Cond::Eq("amenity", "youth_centre")], suggestions: &["amenity=community_centre + community_centre=youth_centre"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "building:type", value: None, key_form: true, conditions: &[Cond::Present("building:type"), Cond::Present("building"), Cond::Ne("building", "yes")], suggestions: &["building"], fixable: false },
    DeprecatedRule { base: Base::Any, key: "escalator", value: None, key_form: true, conditions: &[Cond::Present("escalator")], suggestions: &["highway=steps + conveying=*"], fixable: false },
    DeprecatedRule { base: Base::Any, key: "historic_name", value: None, key_form: true, conditions: &[Cond::Present("historic_name"), Cond::Absent("old_name")], suggestions: &["old_name"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "historic_name", value: None, key_form: true, conditions: &[Cond::Present("historic_name"), Cond::Present("old_name")], suggestions: &["old_name"], fixable: false },
    DeprecatedRule { base: Base::Any, key: "landuse", value: Some("field"), key_form: false, conditions: &[Cond::Eq("landuse", "field")], suggestions: &["landuse=farmland"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "leisure", value: Some("beach"), key_form: false, conditions: &[Cond::Eq("leisure", "beach")], suggestions: &["natural=beach", "leisure=beach_resort"], fixable: false },
    DeprecatedRule { base: Base::Any, key: "leisure", value: Some("club"), key_form: false, conditions: &[Cond::Eq("leisure", "club")], suggestions: &["club=*"], fixable: false },
    DeprecatedRule { base: Base::Any, key: "leisure", value: Some("video_arcade"), key_form: false, conditions: &[Cond::Eq("leisure", "video_arcade")], suggestions: &["leisure=amusement_arcade", "leisure=adult_gaming_centre"], fixable: false },
    DeprecatedRule { base: Base::Any, key: "man_made", value: Some("jetty"), key_form: false, conditions: &[Cond::Eq("man_made", "jetty")], suggestions: &["man_made=pier"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "man_made", value: Some("village_pump"), key_form: false, conditions: &[Cond::Eq("man_made", "village_pump")], suggestions: &["man_made=water_well"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "man_made", value: Some("water_tank"), key_form: false, conditions: &[Cond::Eq("man_made", "water_tank")], suggestions: &["man_made=storage_tank + content=water"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "natural", value: Some("moor"), key_form: false, conditions: &[Cond::Eq("natural", "moor")], suggestions: &["natural=heath", "natural=scrub", "natural=grassland", "natural=wetland", "natural=fell", "natural=tundra", "landuse=meadow + meadow=agricultural"], fixable: false },
    DeprecatedRule { base: Base::Any, key: "noexit", value: Some("no"), key_form: false, conditions: &[Cond::Eq("noexit", "no"), Cond::Absent("fixme")], suggestions: &["fixme=continue"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "noexit", value: Some("no"), key_form: false, conditions: &[Cond::Eq("noexit", "no"), Cond::Present("fixme")], suggestions: &["fixme=continue"], fixable: false },
    DeprecatedRule { base: Base::Any, key: "shop", value: Some("dive"), key_form: false, conditions: &[Cond::Eq("shop", "dive")], suggestions: &["shop=scuba_diving"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "shop", value: Some("furnace"), key_form: false, conditions: &[Cond::Eq("shop", "furnace")], suggestions: &["shop=fireplace", "craft=plumber"], fixable: false },
    DeprecatedRule { base: Base::Any, key: "sport", value: Some("paragliding"), key_form: false, conditions: &[Cond::Eq("sport", "paragliding")], suggestions: &["sport=free_flying"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "tourism", value: Some("bed_and_breakfast"), key_form: false, conditions: &[Cond::Eq("tourism", "bed_and_breakfast")], suggestions: &["tourism=guest_house + guest_house=bed_and_breakfast"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "diaper", value: Some("room"), key_form: false, conditions: &[Cond::Eq("diaper", "room")], suggestions: &["changing_table=room", "changing_table=dedicated_room"], fixable: false },
    DeprecatedRule { base: Base::Any, key: "diaper:male", value: Some("yes"), key_form: false, conditions: &[Cond::Eq("diaper:male", "yes")], suggestions: &["changing_table:location=male_toilet"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "diaper:female", value: Some("yes"), key_form: false, conditions: &[Cond::Eq("diaper:female", "yes")], suggestions: &["changing_table:location=female_toilet"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "diaper:unisex", value: Some("yes"), key_form: false, conditions: &[Cond::Eq("diaper:unisex", "yes")], suggestions: &["changing_table:location=unisex_toilet"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "roof:shape", value: Some("half_hipped"), key_form: false, conditions: &[Cond::Eq("roof:shape", "half_hipped")], suggestions: &["roof:shape=half-hipped"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "bridge_name", value: None, key_form: true, conditions: &[Cond::Present("bridge_name")], suggestions: &["bridge:name"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "access", value: Some("public"), key_form: false, conditions: &[Cond::Eq("access", "public")], suggestions: &["access=yes"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "crossing", value: Some("island"), key_form: false, conditions: &[Cond::Eq("crossing", "island")], suggestions: &["crossing:island=yes"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "recycling:metal", value: None, key_form: true, conditions: &[Cond::Present("recycling:metal")], suggestions: &["recycling:scrap_metal"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "shop", value: Some("dog_grooming"), key_form: false, conditions: &[Cond::Eq("shop", "dog_grooming")], suggestions: &["shop=pet_grooming"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "tower:type", value: Some("branch"), key_form: false, conditions: &[Cond::Eq("tower:type", "branch"), Cond::Eq("branch:type", "cross")], suggestions: &["line_management=cross"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "tower:type", value: Some("termination"), key_form: false, conditions: &[Cond::Eq("tower:type", "termination")], suggestions: &["line_management=termination"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "tower:type", value: Some("transition"), key_form: false, conditions: &[Cond::Eq("tower:type", "transition")], suggestions: &["location:transition=yes"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "tower:type", value: Some("transposing"), key_form: false, conditions: &[Cond::Eq("tower:type", "transposing")], suggestions: &["line_management=transpose"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "tower:type", value: Some("crossing"), key_form: false, conditions: &[Cond::Eq("tower:type", "crossing")], suggestions: &["height=* + design=*"], fixable: false },
    DeprecatedRule { base: Base::Node, key: "pole:type", value: Some("branch"), key_form: false, conditions: &[Cond::Eq("pole:type", "branch"), Cond::Eq("branch:type", "cross")], suggestions: &["line_management=cross"], fixable: true },
    DeprecatedRule { base: Base::Node, key: "pole:type", value: Some("termination"), key_form: false, conditions: &[Cond::Eq("pole:type", "termination")], suggestions: &["line_management=termination"], fixable: true },
    DeprecatedRule { base: Base::Node, key: "pole:type", value: Some("transition"), key_form: false, conditions: &[Cond::Eq("pole:type", "transition")], suggestions: &["location:transition=yes"], fixable: true },
    DeprecatedRule { base: Base::Way, key: "barrier", value: Some("embankment"), key_form: false, conditions: &[Cond::Eq("barrier", "embankment")], suggestions: &["man_made=embankment", "embankment=yes"], fixable: false },
    DeprecatedRule { base: Base::Way, key: "landuse", value: Some("churchyard"), key_form: false, conditions: &[Cond::Eq("landuse", "churchyard")], suggestions: &["landuse=religious", "amenity=graveyard"], fixable: false },
    DeprecatedRule { base: Base::Any, key: "sloped_curb", value: Some("no"), key_form: false, conditions: &[Cond::Eq("sloped_curb", "no"), Cond::Absent("kerb")], suggestions: &["kerb=yes"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "unnamed", value: Some("yes"), key_form: false, conditions: &[Cond::Eq("unnamed", "yes")], suggestions: &["noname=yes"], fixable: true },
    DeprecatedRule { base: Base::Way, key: "bicycle:oneway", value: None, key_form: true, conditions: &[Cond::Present("bicycle:oneway")], suggestions: &["oneway:bicycle"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "building:height", value: None, key_form: true, conditions: &[Cond::Present("building:height")], suggestions: &["height"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "building:min_height", value: None, key_form: true, conditions: &[Cond::Present("building:min_height")], suggestions: &["min_height"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "car", value: None, key_form: true, conditions: &[Cond::Present("car")], suggestions: &["motorcar"], fixable: true },
    DeprecatedRule { base: Base::Node, key: "exit_to", value: None, key_form: true, conditions: &[Cond::Present("exit_to")], suggestions: &["destination"], fixable: false },
    DeprecatedRule { base: Base::Any, key: "water", value: Some("riverbank"), key_form: false, conditions: &[Cond::Eq("water", "riverbank"), Cond::Absent("natural")], suggestions: &["natural=water + water=river"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "water", value: Some("riverbank"), key_form: false, conditions: &[Cond::Eq("water", "riverbank"), Cond::Present("natural")], suggestions: &["natural=water + water=river"], fixable: false },
    DeprecatedRule { base: Base::Way, key: "stream", value: Some("intermittent"), key_form: false, conditions: &[Cond::Eq("stream", "intermittent")], suggestions: &["intermittent=yes", "seasonal=yes"], fixable: false },
    DeprecatedRule { base: Base::Any, key: "shop", value: Some("lamps"), key_form: false, conditions: &[Cond::Eq("shop", "lamps")], suggestions: &["shop=lighting"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "access", value: Some("customer"), key_form: false, conditions: &[Cond::Eq("access", "customer")], suggestions: &["access=customers"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "addr:inclusion", value: Some("estimated"), key_form: false, conditions: &[Cond::Eq("addr:inclusion", "estimated")], suggestions: &["addr:inclusion=estimate"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "building", value: Some("apartment"), key_form: false, conditions: &[Cond::Eq("building", "apartment")], suggestions: &["building=apartments"], fixable: true },
    DeprecatedRule { base: Base::Node, key: "lamp_mount", value: Some("bent mast"), key_form: false, conditions: &[Cond::Eq("lamp_mount", "bent mast")], suggestions: &["lamp_mount=bent_mast"], fixable: true },
    DeprecatedRule { base: Base::Node, key: "lamp_mount", value: Some("straight mast"), key_form: false, conditions: &[Cond::Eq("lamp_mount", "straight mast")], suggestions: &["lamp_mount=straight_mast"], fixable: true },
    DeprecatedRule { base: Base::Node, key: "lamp_type", value: Some("electrical"), key_form: false, conditions: &[Cond::Eq("lamp_type", "electrical")], suggestions: &["lamp_type=electric"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "generator:type", value: Some("solar_photovoltaic_panels"), key_form: false, conditions: &[Cond::Eq("generator:type", "solar_photovoltaic_panels")], suggestions: &["generator:type=solar_photovoltaic_panel"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "building", value: Some("part"), key_form: false, conditions: &[Cond::Eq("building", "part")], suggestions: &["building:part=yes"], fixable: false },
    DeprecatedRule { base: Base::Any, key: "natural", value: Some("sink_hole"), key_form: false, conditions: &[Cond::Eq("natural", "sink_hole")], suggestions: &["natural=sinkhole"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "climbing:grade:UIAA:min", value: None, key_form: true, conditions: &[Cond::Present("climbing:grade:UIAA:min")], suggestions: &["climbing:grade:uiaa:min"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "climbing:grade:UIAA:max", value: None, key_form: true, conditions: &[Cond::Present("climbing:grade:UIAA:max")], suggestions: &["climbing:grade:uiaa:max"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "climbing:grade:UIAA:mean", value: None, key_form: true, conditions: &[Cond::Present("climbing:grade:UIAA:mean")], suggestions: &["climbing:grade:uiaa:mean"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "climbing:grade:UIAA", value: None, key_form: true, conditions: &[Cond::Present("climbing:grade:UIAA")], suggestions: &["climbing:grade:uiaa"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "Fixme", value: None, key_form: true, conditions: &[Cond::Present("Fixme")], suggestions: &["fixme"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "amenity", value: Some("embassy"), key_form: false, conditions: &[Cond::Eq("amenity", "embassy")], suggestions: &["office=diplomatic + diplomatic=embassy"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "service:bicycle:chaintool", value: None, key_form: true, conditions: &[Cond::Present("service:bicycle:chaintool")], suggestions: &["service:bicycle:chain_tool"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "transformer", value: Some("minor_distribution"), key_form: false, conditions: &[Cond::Eq("transformer", "minor_distribution")], suggestions: &["transformer=distribution"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "transformer", value: Some("traction"), key_form: false, conditions: &[Cond::Eq("transformer", "traction")], suggestions: &["transformer=main"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "transformer", value: Some("auto"), key_form: false, conditions: &[Cond::Eq("transformer", "auto")], suggestions: &["transformer=* + windings:auto=yes"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "building:roof:shape", value: None, key_form: true, conditions: &[Cond::Present("building:roof:shape")], suggestions: &["roof:shape"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "man_made", value: Some("pumping_rig"), key_form: false, conditions: &[Cond::Eq("man_made", "pumping_rig"), Cond::Absent("pump_mechanism"), Cond::Absent("mechanical_driver"), Cond::Absent("mechanical_coupling")], suggestions: &["man_made=petroleum_well", "man_made=water_well"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "pump:type", value: Some("beam_pump"), key_form: false, conditions: &[Cond::Eq("pump:type", "beam_pump"), Cond::Absent("pump_mechanism"), Cond::Absent("mechanical_driver"), Cond::Absent("mechanical_coupling")], suggestions: &["pump_mechanism"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "substance", value: Some("heat"), key_form: false, conditions: &[Cond::Eq("substance", "heat")], suggestions: &["substance=hot_water", "substance=steam"], fixable: false },
    DeprecatedRule { base: Base::Any, key: "landuse", value: Some("school"), key_form: false, conditions: &[Cond::Eq("landuse", "school")], suggestions: &["amenity=college", "amenity=school", "amenity=university", "landuse=education"], fixable: false },
    DeprecatedRule { base: Base::Any, key: "surface", value: Some("decoturf"), key_form: false, conditions: &[Cond::Eq("surface", "decoturf")], suggestions: &["surface=acrylic"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "school", value: Some("entrance"), key_form: false, conditions: &[Cond::Eq("school", "entrance")], suggestions: &["entrance=yes", "entrance=main"], fixable: false },
    DeprecatedRule { base: Base::Any, key: "toilet", value: None, key_form: true, conditions: &[Cond::Present("toilet"), Cond::Absent("toilets")], suggestions: &["toilets"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "toilet", value: None, key_form: true, conditions: &[Cond::Present("toilet"), Cond::Present("toilets")], suggestions: &["toilets"], fixable: false },
    DeprecatedRule { base: Base::Any, key: "type", value: Some("turnlanes:turns"), key_form: false, conditions: &[Cond::Eq("type", "turnlanes:turns")], suggestions: &["type=connectivity"], fixable: false },
    DeprecatedRule { base: Base::Any, key: "street_cabinet", value: Some("power"), key_form: false, conditions: &[Cond::Eq("street_cabinet", "power")], suggestions: &["utility=power"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "street_cabinet", value: Some("telecom"), key_form: false, conditions: &[Cond::Eq("street_cabinet", "telecom")], suggestions: &["utility=telecom"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "street_cabinet", value: Some("gas"), key_form: false, conditions: &[Cond::Eq("street_cabinet", "gas")], suggestions: &["utility=gas"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "street_cabinet", value: Some("street_lighting"), key_form: false, conditions: &[Cond::Eq("street_cabinet", "street_lighting")], suggestions: &["utility=street_lighting"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "street_cabinet", value: Some("water"), key_form: false, conditions: &[Cond::Eq("street_cabinet", "water")], suggestions: &["utility=water"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "street_cabinet", value: Some("water_management"), key_form: false, conditions: &[Cond::Eq("street_cabinet", "water_management")], suggestions: &["utility=water"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "industrial", value: Some("gas"), key_form: false, conditions: &[Cond::Eq("industrial", "gas")], suggestions: &["utility=gas"], fixable: true },
    DeprecatedRule { base: Base::Area, key: "parking:orientation", value: None, key_form: false, conditions: &[Cond::Present("parking:orientation"), Cond::Absent("orientation")], suggestions: &["{1.key}={0.value}"], fixable: true },
    DeprecatedRule { base: Base::Any, key: "residential", value: Some("condominium"), key_form: false, conditions: &[Cond::Eq("residential", "condominium")], suggestions: &["residential=apartments + condo=*"], fixable: false },
    DeprecatedRule { base: Base::Relation, key: "route", value: Some("power"), key_form: false, conditions: &[Cond::Eq("route", "power")], suggestions: &["type=power + power=circuit"], fixable: false },
    DeprecatedRule { base: Base::Relation, key: "power", value: Some("branch"), key_form: false, conditions: &[Cond::Eq("power", "branch")], suggestions: &["type=power + power=line_section"], fixable: false },
];

fn cond_matches(cond: &Cond, tags: &Tags) -> bool {
    match cond {
        Cond::Present(key) => tags.contains_key(key),
        Cond::Absent(key) => !tags.contains_key(key),
        Cond::Eq(key, value) => tags.get(key) == Some(*value),
        Cond::Ne(key, value) => tags.get(key) != Some(*value),
    }
}

/// Simple `deprecated.mapcss` rules.
fn deprecated(kind: Kind, tags: &Tags) -> Vec<(String, Option<String>, Severity, bool)> {
    let mut result = Vec::new();
    for rule in DEPRECATED_RULES {
        if !base_matches(&rule.base, kind) {
            continue;
        }
        if !rule.conditions.iter().all(|cond| cond_matches(cond, tags)) {
            continue;
        }
        let object = if rule.key_form {
            rule.key.to_string()
        } else if let Some(value) = rule.value {
            format!("{}={}", rule.key, value)
        } else {
            format!("{}={}", rule.key, tags.get(rule.key).unwrap_or(""))
        };
        let mut description = format!("{object} is deprecated");
        if !rule.suggestions.is_empty() {
            description.push_str(", use ");
            description.push_str(&rule.suggestions.join(" or "));
            description.push_str(" instead");
        }
        result.push((
            "deprecated tagging".to_string(),
            Some(description),
            Severity::Warning,
            rule.fixable,
        ));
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
