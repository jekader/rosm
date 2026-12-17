//! Built-in tagging presets.
//!
//! JOSM's presets are XML definitions with combos, groups and items; this is
//! the reduced form the GUI needs: a named group of fixed tags that can be
//! searched by name, group or tag and applied to a primitive as one undoable
//! command. The catalog is plain data so it is shared by the GUI and tests.

use crate::model::Tags;

#[path = "preset_xml.rs"]
pub mod xml;

pub use xml::{
    LocaleStrings, NoTranslation, PresetCatalog, PresetField, PresetItem, PresetKind,
    PresetLinkInfo, PresetSource, PresetTextKey, PresetTranslator, fix_preset_string,
    preset_context_key,
};

/// One named tag set.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Preset {
    pub name: &'static str,
    pub group: &'static str,
    pub tags: &'static [(&'static str, &'static str)],
}

impl Preset {
    /// `Residential (Highway)` - the label used in the preset list.
    pub fn label(&self) -> String {
        format!("{} ({})", self.name, self.group)
    }

    /// The tags as an owned tag map.
    pub fn tag_map(&self) -> Tags {
        let mut tags = Tags::new();
        for (key, value) in self.tags {
            tags.put(*key, *value);
        }
        tags
    }

    /// Case-insensitive match on name, group, or any key/value.
    pub fn matches(&self, query: &str) -> bool {
        let query = query.trim().to_ascii_lowercase();
        if query.is_empty() {
            return true;
        }
        self.name.to_ascii_lowercase().contains(&query)
            || self.group.to_ascii_lowercase().contains(&query)
            || self.tags.iter().any(|(key, value)| {
                key.to_ascii_lowercase().contains(&query)
                    || value.to_ascii_lowercase().contains(&query)
                    || format!("{key}={value}").contains(&query)
            })
    }
}

const fn preset(
    group: &'static str,
    name: &'static str,
    tags: &'static [(&'static str, &'static str)],
) -> Preset {
    Preset { name, group, tags }
}

/// The built-in catalog, grouped like JOSM's default preset menu.
pub static PRESETS: &[Preset] = &[
    // Highways
    preset("Highway", "Residential", &[("highway", "residential")]),
    preset("Highway", "Service", &[("highway", "service")]),
    preset("Highway", "Footway", &[("highway", "footway")]),
    preset("Highway", "Path", &[("highway", "path")]),
    preset("Highway", "Track", &[("highway", "track")]),
    preset("Highway", "Primary", &[("highway", "primary")]),
    preset("Highway", "Pedestrian", &[("highway", "pedestrian")]),
    preset("Highway", "Steps", &[("highway", "steps")]),
    // Buildings
    preset("Building", "Yes", &[("building", "yes")]),
    preset("Building", "House", &[("building", "house")]),
    preset("Building", "Garage", &[("building", "garage")]),
    // Amenities
    preset("Amenity", "Bench", &[("amenity", "bench")]),
    preset("Amenity", "Restaurant", &[("amenity", "restaurant")]),
    preset("Amenity", "Parking", &[("amenity", "parking")]),
    preset("Amenity", "Cafe", &[("amenity", "cafe")]),
    preset("Amenity", "School", &[("amenity", "school")]),
    // Natural
    preset("Natural", "Tree", &[("natural", "tree")]),
    preset("Natural", "Water", &[("natural", "water")]),
    preset("Natural", "Wood", &[("natural", "wood")]),
    // Landuse
    preset("Landuse", "Residential", &[("landuse", "residential")]),
    preset("Landuse", "Grass", &[("landuse", "grass")]),
    preset("Landuse", "Farmland", &[("landuse", "farmland")]),
    // Railways and waterways
    preset("Railway", "Rail", &[("railway", "rail")]),
    preset("Waterway", "River", &[("waterway", "river")]),
    preset("Waterway", "Stream", &[("waterway", "stream")]),
    // Barriers
    preset("Barrier", "Hedge", &[("barrier", "hedge")]),
    preset("Barrier", "Fence", &[("barrier", "fence")]),
    // Shops
    preset("Shop", "Supermarket", &[("shop", "supermarket")]),
    preset("Shop", "Bakery", &[("shop", "bakery")]),
    // Addresses
    preset(
        "Address",
        "House number",
        &[("addr:housenumber", ""), ("addr:street", "")],
    ),
];

/// Every preset matching `query`, in catalog order.
pub fn search(query: &str) -> Vec<&'static Preset> {
    PRESETS
        .iter()
        .filter(|preset| preset.matches(query))
        .collect()
}

// ---------------------------------------------------------------------------
// Relation presets and their member roles
// ---------------------------------------------------------------------------

/// A primitive type a relation role accepts (JOSM's `TaggingPresetType`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PresetType {
    Node,
    Way,
    ClosedWay,
    Multipolygon,
    Relation,
}

impl PresetType {
    pub fn label(self) -> &'static str {
        match self {
            Self::Node => "node",
            Self::Way => "way",
            Self::ClosedWay => "closedway",
            Self::Multipolygon => "multipolygon",
            Self::Relation => "relation",
        }
    }
}

/// One `<role>` of a relation preset: which member role it describes, the
/// member types it accepts, whether it is required and how many are allowed.
#[derive(Clone, Copy, Debug)]
pub struct RoleDef {
    /// The member role (`""` is the empty role). JOSM can also treat this as a
    /// regular expression; the minimal catalog only uses plain keys.
    pub key: &'static str,
    /// Accepted member types; empty means any type.
    pub types: &'static [PresetType],
    pub required: bool,
    /// Exact allowed count when non-zero, otherwise unlimited.
    pub count: u32,
    /// Optional JOSM search expression the member must match.
    pub member_expression: Option<&'static str>,
}

impl RoleDef {
    /// Whether a member role is described by this definition.
    pub fn is_role(&self, role: &str) -> bool {
        self.key == role
    }

    /// JOSM `Roles.Role#getValidCount`: the count this role would accept
    /// given how many members carry it.
    pub fn valid_count(&self, count: u32) -> u32 {
        if self.count > 0 && !self.required {
            if count != 0 { self.count } else { 0 }
        } else if self.count > 0 {
            self.count
        } else if !self.required || count != 0 {
            count
        } else {
            1
        }
    }
}

/// One identifying tag of a relation preset. An empty `values` list means the
/// key only has to be present; otherwise the value must be one of them.
#[derive(Clone, Copy, Debug)]
pub struct TagPattern {
    pub key: &'static str,
    pub values: &'static [&'static str],
}

impl TagPattern {
    fn matches(&self, tags: &Tags) -> bool {
        match tags.get(self.key) {
            None => false,
            Some(value) => self.values.is_empty() || self.values.contains(&value),
        }
    }
}

/// A relation tagging preset with the roles its members may have.
#[derive(Clone, Copy, Debug)]
pub struct RelationPreset {
    pub name: &'static str,
    pub tags: &'static [TagPattern],
    pub roles: &'static [RoleDef],
}

impl RelationPreset {
    /// Every identifying tag matches (JOSM `TaggingPresetItem.matches`).
    pub fn matches(&self, tags: &Tags) -> bool {
        !self.tags.is_empty() && self.tags.iter().all(|pattern| pattern.matches(tags))
    }
}

/// Every relation preset whose identifying tags match, in catalog order.
pub fn matching_relation_presets(tags: &Tags) -> Vec<&'static RelationPreset> {
    RELATION_PRESETS
        .iter()
        .filter(|preset| preset.matches(tags))
        .collect()
}

const NODE: &[PresetType] = &[PresetType::Node];
const WAY: &[PresetType] = &[PresetType::Way];
const WAY_CLOSED: &[PresetType] = &[PresetType::Way, PresetType::ClosedWay];
const NODE_CLOSED: &[PresetType] = &[PresetType::Node, PresetType::ClosedWay];
const NODE_WAY: &[PresetType] = &[PresetType::Node, PresetType::Way];
const NODE_WAY_CLOSED: &[PresetType] = &[
    PresetType::Node,
    PresetType::Way,
    PresetType::ClosedWay,
];
const WAY_OR_RELATION: &[PresetType] =
    &[PresetType::Way, PresetType::ClosedWay, PresetType::Relation];
const ANY_AREA: &[PresetType] = &[
    PresetType::Node,
    PresetType::Way,
    PresetType::ClosedWay,
    PresetType::Multipolygon,
];
const MULTIPOLYGON_OR_CLOSED: &[PresetType] = &[PresetType::ClosedWay, PresetType::Multipolygon];
const RELATION: &[PresetType] = &[PresetType::Relation];

const fn role(
    key: &'static str,
    types: &'static [PresetType],
    required: bool,
    count: u32,
) -> RoleDef {
    RoleDef {
        key,
        types,
        required,
        count,
        member_expression: None,
    }
}

const fn role_expr(
    key: &'static str,
    types: &'static [PresetType],
    required: bool,
    count: u32,
    member_expression: &'static str,
) -> RoleDef {
    RoleDef {
        key,
        types,
        required,
        count,
        member_expression: Some(member_expression),
    }
}

const fn tag(key: &'static str, values: &'static [&'static str]) -> TagPattern {
    TagPattern { key, values }
}

/// The minimal subset of JOSM's relation preset roles the validator checks.
/// Each entry mirrors the corresponding `<item>` of `defaultpresets.xml` but
/// keeps only the identifying tags and the role definitions.
pub static RELATION_PRESETS: &[RelationPreset] = &[
    RelationPreset {
        name: "Multipolygon",
        tags: &[tag("type", &["multipolygon"])],
        roles: &[
            role("outer", WAY_CLOSED, true, 0),
            role("inner", WAY_CLOSED, false, 0),
        ],
    },
    RelationPreset {
        name: "Boundary",
        tags: &[tag("type", &["boundary"])],
        roles: &[
            role("outer", WAY_CLOSED, true, 0),
            role("inner", WAY_CLOSED, false, 0),
            role("subarea", RELATION, false, 0),
            role("admin_centre", NODE, false, 1),
            role("label", NODE, false, 1),
        ],
    },
    RelationPreset {
        name: "Route",
        // JOSM only has specific Public Transport Route presets, all of which
        // require public_transport:version=2; without it there are no roles and
        // RelationChecker falls back to the "route scheme" hint.
        tags: &[
            tag("type", &["route", "superroute"]),
            tag("public_transport:version", &["2"]),
        ],
        roles: &[
            role("", WAY_OR_RELATION, true, 0),
            role("forward", WAY_CLOSED, false, 0),
            role("backward", WAY_CLOSED, false, 0),
            role("alternative", WAY_OR_RELATION, false, 0),
            role("approach", WAY_OR_RELATION, false, 0),
            role("excursion", WAY_OR_RELATION, false, 0),
            role("connection", WAY_OR_RELATION, false, 0),
            role_expr("stop", NODE, false, 0, "public_transport=stop_position"),
            role("stop_exit_only", NODE, false, 0),
            role("stop_entry_only", NODE, false, 0),
            role_expr("platform", ANY_AREA, false, 0, "public_transport=platform"),
            role("platform_exit_only", ANY_AREA, false, 0),
            role("platform_entry_only", ANY_AREA, false, 0),
            role("hail_and_ride", WAY_CLOSED, false, 0),
            role_expr("guidepost", NODE, false, 0, "information=guidepost"),
        ],
    },
    RelationPreset {
        name: "Route Master",
        tags: &[tag("type", &["route_master"])],
        roles: &[role_expr("", RELATION, true, 0, "type=route")],
    },
    RelationPreset {
        name: "Superroute",
        tags: &[tag("type", &["superroute"])],
        roles: &[role_expr("", RELATION, true, 0, "type=route")],
    },
    RelationPreset {
        name: "Bicycle Route",
        tags: &[tag("type", &["route"]), tag("route", &["bicycle"])],
        roles: &[
            role_expr("", WAY_CLOSED, false, 0, "highway|route=ferry|leisure=track"),
            role_expr("forward", WAY_CLOSED, false, 0, "highway|route=ferry|leisure=track"),
            role_expr("backward", WAY_CLOSED, false, 0, "highway|route=ferry|leisure=track"),
            role_expr("guidepost", NODE, false, 0, "information=guidepost"),
        ],
    },
    RelationPreset {
        name: "Mountain Biking Route",
        tags: &[tag("type", &["route"]), tag("route", &["mtb"])],
        roles: &[
            role_expr("", WAY_CLOSED, false, 0, "highway|route=ferry|leisure=track"),
            role_expr("forward", WAY_CLOSED, false, 0, "highway|route=ferry|leisure=track"),
            role_expr("backward", WAY_CLOSED, false, 0, "highway|route=ferry|leisure=track"),
            role_expr("guidepost", NODE, false, 0, "information=guidepost"),
        ],
    },
    RelationPreset {
        name: "Fitness Trail",
        tags: &[tag("type", &["route"]), tag("route", &["fitness_trail"])],
        roles: &[
            role_expr("", WAY_CLOSED, false, 0, "highway|route=ferry|leisure=track"),
            role_expr("forward", WAY_CLOSED, false, 0, "highway|route=ferry|leisure=track"),
            role_expr("backward", WAY_CLOSED, false, 0, "highway|route=ferry|leisure=track"),
            role_expr("guidepost", NODE, false, 0, "information=guidepost"),
            role("start", NODE, false, 0),
            role("stop", NODE, false, 0),
            role("start_stop", NODE, false, 0),
            role_expr("", NODE_WAY_CLOSED, false, 0, "leisure=fitness_station"),
            role_expr("station", NODE_WAY_CLOSED, false, 0, "leisure=fitness_station"),
        ],
    },
    RelationPreset {
        name: "Railway Route",
        tags: &[tag("type", &["route"]), tag("route", &["railway"])],
        roles: &[role_expr("", WAY, true, 0, "railway|route=ferry")],
    },
    RelationPreset {
        name: "Road Route",
        tags: &[tag("type", &["route"]), tag("route", &["road"])],
        roles: &[
            role_expr("", WAY_CLOSED, false, 0, "highway|route=ferry"),
            role_expr("forward", WAY_CLOSED, false, 0, "highway|route=ferry"),
            role_expr("backward", WAY_CLOSED, false, 0, "highway|route=ferry"),
            role_expr("link", WAY_CLOSED, false, 0, "highway|route=ferry"),
            role_expr("guidepost", NODE, false, 0, "information=guidepost"),
        ],
    },
    RelationPreset {
        name: "Piste Route",
        tags: &[tag("type", &["route"]), tag("route", &["piste"])],
        roles: &[
            role("", WAY, false, 0),
            role("forward", WAY, false, 0),
            role("backward", WAY, false, 0),
            role("link", WAY, false, 0),
            role("shortcut", WAY, false, 0),
            role("variant", WAY, false, 0),
            role("start", NODE, false, 0),
            role_expr("guidepost", NODE, false, 0, "information=guidepost"),
        ],
    },
    RelationPreset {
        name: "Building",
        tags: &[tag("type", &["building"])],
        roles: &[
            role_expr(
                "outline",
                MULTIPOLYGON_OR_CLOSED,
                true,
                1,
                "building=*",
            ),
            role_expr(
                "part",
                MULTIPOLYGON_OR_CLOSED,
                true,
                0,
                "\"building:part\"=*",
            ),
            role("ridge", WAY_CLOSED, false, 0),
            role("edge", WAY_CLOSED, false, 0),
        ],
    },
    RelationPreset {
        name: "Lane Connectivity",
        tags: &[tag("type", &["connectivity"])],
        roles: &[
            role("from", WAY, true, 1),
            role("via", NODE_WAY, true, 0),
            role("to", WAY, true, 1),
        ],
    },
    RelationPreset {
        name: "Hiking Route",
        tags: &[tag("type", &["route"]), tag("route", &["hiking"])],
        roles: &[
            role_expr("", WAY_OR_RELATION, true, 0, "highway|route=ferry"),
            role_expr("alternative", WAY_OR_RELATION, false, 0, "highway|route=ferry"),
            role_expr("approach", WAY_OR_RELATION, false, 0, "highway|route=ferry"),
            role_expr("excursion", WAY_OR_RELATION, false, 0, "highway|route=ferry"),
            role_expr("connection", WAY_OR_RELATION, false, 0, "highway|route=ferry"),
            role_expr("", NODE_CLOSED, false, 0, "tourism|amenity"),
            role_expr(
                "",
                NODE_CLOSED,
                false,
                0,
                "natural=peak|natural=volcano|mountain_pass=yes|natural=water|tourism=viewpoint|amenity=drinking_water|natural=spring|place=locality",
            ),
            role_expr("guidepost", NODE, false, 0, "information=guidepost"),
        ],
    },
    RelationPreset {
        name: "Walking Route",
        tags: &[tag("type", &["route"]), tag("route", &["foot"])],
        roles: &[
            role_expr("", WAY_OR_RELATION, true, 0, "highway|route=ferry"),
            role_expr("alternative", WAY_OR_RELATION, false, 0, "highway|route=ferry"),
            role_expr("approach", WAY_OR_RELATION, false, 0, "highway|route=ferry"),
            role_expr("excursion", WAY_OR_RELATION, false, 0, "highway|route=ferry"),
            role_expr("connection", WAY_OR_RELATION, false, 0, "highway|route=ferry"),
            role_expr("", NODE_CLOSED, false, 0, "tourism|amenity"),
            role_expr(
                "",
                NODE_CLOSED,
                false,
                0,
                "natural=peak|natural=volcano|mountain_pass=yes|natural=water|tourism=viewpoint|amenity=drinking_water|natural=spring|place=locality",
            ),
            role_expr("guidepost", NODE, false, 0, "information=guidepost"),
        ],
    },
    RelationPreset {
        name: "Stop Area",
        tags: &[
            tag("type", &["public_transport"]),
            tag("public_transport", &["stop_area"]),
        ],
        roles: &[
            role_expr("stop", NODE, false, 0, "public_transport=stop_position"),
            role_expr("platform", ANY_AREA, false, 0, "public_transport=platform"),
            role_expr("", NODE, false, 0, "railway=subway_entrance"),
            role_expr("", ANY_AREA, false, 0, "amenity|public_transport=station"),
        ],
    },
    RelationPreset {
        name: "Route Network",
        tags: &[tag("type", &["network"])],
        roles: &[role("", RELATION, true, 0)],
    },
    RelationPreset {
        name: "Waterway",
        tags: &[tag("type", &["waterway"])],
        roles: &[
            role("", WAY, false, 0),
            role("main_stream", WAY, false, 0),
            role("side_stream", WAY, false, 0),
            role("spring", NODE, false, 0),
            role("mouth", NODE, false, 0),
        ],
    },
    RelationPreset {
        name: "Associated Street",
        tags: &[tag("type", &["associatedStreet"])],
        roles: &[
            role_expr("street", WAY_CLOSED, true, 0, "highway"),
            role("house", ANY_AREA, true, 0),
            role("address", ANY_AREA, false, 0),
        ],
    },
    RelationPreset {
        name: "Street",
        tags: &[tag("type", &["street"])],
        roles: &[
            role("street", WAY, true, 0),
            role("address", ANY_AREA, false, 0),
            role("house", ANY_AREA, false, 0),
            role("associated", ANY_AREA, false, 0),
        ],
    },
    RelationPreset {
        name: "Site",
        tags: &[tag("type", &["site"])],
        roles: &[
            role("label", NODE, false, 0),
            role("perimeter", MULTIPOLYGON_OR_CLOSED, false, 1),
            role("entrance", NODE, false, 0),
            role("", ANY_AREA, false, 0),
        ],
    },
    RelationPreset {
        name: "Bridge",
        tags: &[tag("type", &["bridge"])],
        roles: &[
            role("across", WAY, false, 0),
            role("under", WAY, false, 0),
            role("outline", MULTIPOLYGON_OR_CLOSED, false, 1),
            role("edge", WAY, false, 0),
        ],
    },
    RelationPreset {
        name: "Tunnel",
        tags: &[tag("type", &["tunnel"])],
        roles: &[
            role("through", WAY, true, 0),
            role("outline", MULTIPOLYGON_OR_CLOSED, false, 1),
            role("edge", WAY, false, 0),
        ],
    },
    RelationPreset {
        name: "Enforcement",
        tags: &[tag("type", &["enforcement"])],
        roles: &[
            // JOSM: node, way or closed way (the device can be a camera node
            // or the monitored way itself).
            role("device", NODE_WAY_CLOSED, true, 0),
            role("from", NODE, true, 0),
            role("to", NODE, false, 0),
            role("force", NODE, false, 0),
        ],
    },
    RelationPreset {
        name: "Destination Sign",
        tags: &[tag("type", &["destination_sign"])],
        roles: &[
            role("from", WAY_CLOSED, false, 0),
            role("intersection", NODE, false, 1),
            role("to", WAY_CLOSED, true, 1),
            role("sign", NODE, false, 0),
        ],
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_is_non_empty_with_unique_labels() {
        assert!(!PRESETS.is_empty());
        let mut labels: Vec<String> = PRESETS.iter().map(Preset::label).collect();
        labels.sort();
        labels.dedup();
        assert_eq!(labels.len(), PRESETS.len(), "no duplicate preset labels");
    }

    #[test]
    fn search_matches_name_group_and_tags() {
        let residential = search("residential");
        assert!(residential.iter().any(|preset| preset.group == "Highway"));
        assert!(residential.iter().any(|preset| preset.group == "Landuse"));

        let buildings = search("BUILDING");
        assert!(buildings.len() >= 2);
        assert!(buildings.iter().all(|preset| {
            preset.group == "Building" || preset.tags.iter().any(|(key, _)| *key == "building")
        }));

        assert!(
            search("highway=footway")
                .iter()
                .any(|preset| preset.name == "Footway")
        );
        assert_eq!(search("").len(), PRESETS.len());
        assert!(search("no such preset").is_empty());
    }

    #[test]
    fn tag_map_holds_the_preset_tags() {
        let footway = search("footway")
            .into_iter()
            .find(|preset| preset.group == "Highway" && preset.name == "Footway")
            .unwrap();
        assert_eq!(footway.tag_map().get("highway"), Some("footway"));
        assert_eq!(footway.label(), "Footway (Highway)");
    }

    #[test]
    fn relation_presets_match_on_their_tags() {
        let mut tags = Tags::new();
        tags.put("type", "route_master");
        let matched = matching_relation_presets(&tags);
        assert_eq!(matched.len(), 1);
        assert_eq!(matched[0].name, "Route Master");

        tags.put("type", "route");
        tags.put("route", "bus");
        tags.put("public_transport:version", "2");
        let matched = matching_relation_presets(&tags);
        assert_eq!(matched.len(), 1);
        assert_eq!(matched[0].name, "Route");

        let mut stop_area = Tags::new();
        stop_area.put("type", "public_transport");
        stop_area.put("public_transport", "stop_area");
        assert_eq!(matching_relation_presets(&stop_area)[0].name, "Stop Area");

        let mut unknown = Tags::new();
        unknown.put("type", "no_such_relation_type");
        assert!(matching_relation_presets(&unknown).is_empty());
    }

    #[test]
    fn a_tag_pattern_with_values_is_an_exact_match() {
        let pattern = tag("route", &["bus", "tram"]);
        let mut tags = Tags::new();
        tags.put("route", "bus");
        assert!(pattern.matches(&tags));
        tags.put("route", "ferry");
        assert!(!pattern.matches(&tags));
        tags.remove("route");
        assert!(!pattern.matches(&tags));
    }

    #[test]
    fn valid_counts_follow_josms_role_rules() {
        let required = role("outer", WAY_CLOSED, true, 0);
        assert_eq!(required.valid_count(0), 1);
        assert_eq!(required.valid_count(3), 3);
        let one = role("label", NODE, false, 1);
        assert_eq!(one.valid_count(0), 0);
        assert_eq!(one.valid_count(1), 1);
        assert_eq!(one.valid_count(2), 1);
        let optional = role("inner", WAY_CLOSED, false, 0);
        assert_eq!(optional.valid_count(0), 0);
        assert_eq!(optional.valid_count(4), 4);
        let exactly_two = role("admin_centre", NODE, true, 2);
        assert_eq!(exactly_two.valid_count(0), 2);
        assert_eq!(exactly_two.valid_count(2), 2);
    }

    #[test]
    fn role_keys_are_plain_roles_in_the_minimal_catalog() {
        let role = role("stop", NODE, false, 0);
        assert!(role.is_role("stop"));
        assert!(!role.is_role("stop_exit_only"));
        assert!(!role.is_role(""));
        assert!(
            RELATION_PRESETS
                .iter()
                .flat_map(|preset| preset.roles)
                .any(|role| role.member_expression.is_some())
        );
    }
}
