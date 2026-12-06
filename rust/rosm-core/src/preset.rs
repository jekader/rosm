//! Built-in tagging presets.
//!
//! JOSM's presets are XML definitions with combos, groups and items; this is
//! the reduced form the GUI needs: a named group of fixed tags that can be
//! searched by name, group or tag and applied to a primitive as one undoable
//! command. The catalog is plain data so it is shared by the GUI and tests.

use crate::model::Tags;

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
    PRESETS.iter().filter(|preset| preset.matches(query)).collect()
}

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
            preset.group == "Building"
                || preset.tags.iter().any(|(key, _)| *key == "building")
        }));

        assert!(search("highway=footway")
            .iter()
            .any(|preset| preset.name == "Footway"));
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
}
