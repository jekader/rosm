//! The OSM data model used by the headless `validate` command, and its bridge to the
//! `rosm-core` OSM XML reader.
//!
//! The model mirrors the parts of JOSM's model the observable behaviour depends on: ordered
//! tags, local (negative) ids, and ways that keep their node order. Files are opened with
//! `rosm_core::xml`, which preserves document order; `validate` visits primitives in that
//! order, so the conversion keeps it instead of sorting by id.

use std::io;
use std::path::Path;

/// Tags in insertion order (JOSM's `TagMap` preserves the order keys were first put in,
/// which the GeoJSON writer exposes as the property order).
#[derive(Clone, Debug, Default)]
pub struct Tags(Vec<(String, String)>);

impl Tags {
    pub fn new() -> Self {
        Self(Vec::new())
    }

    /// Puts a tag. A repeated key keeps its original position and takes the new value.
    pub fn put(&mut self, key: impl Into<String>, value: impl Into<String>) {
        let key = key.into();
        let value = value.into();
        if let Some(slot) = self.0.iter_mut().find(|(k, _)| *k == key) {
            slot.1 = value;
        } else {
            self.0.push((key, value));
        }
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.0
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    pub fn contains_key(&self, key: &str) -> bool {
        self.get(key).is_some()
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        self.0.iter().map(|(k, v)| (k.as_str(), v.as_str()))
    }
}

#[derive(Clone, Debug)]
pub struct Node {
    pub id: i64,
    pub lon: f64,
    pub lat: f64,
    pub tags: Tags,
}

#[derive(Clone, Debug)]
pub struct Way {
    pub id: i64,
    pub nodes: Vec<i64>,
    pub tags: Tags,
}

#[derive(Clone, Debug)]
#[allow(dead_code)]
pub struct Relation {
    pub id: i64,
    /// (type, id, role) in member order.
    pub members: Vec<(String, i64, String)>,
    pub tags: Tags,
}

/// The `<bounds>` rectangle of a data source (`org.openstreetmap.josm.data.Bounds`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bounds {
    pub min_lat: f64,
    pub min_lon: f64,
    pub max_lat: f64,
    pub max_lon: f64,
}

impl Bounds {
    fn crosses_180th_meridian(&self) -> bool {
        self.min_lon > self.max_lon
    }

    /// `Bounds.contains(ILatLon)`: inclusive on every edge.
    pub fn contains(&self, lon: f64, lat: f64) -> bool {
        if lat < self.min_lat || lat > self.max_lat {
            return false;
        }
        if self.crosses_180th_meridian() {
            !(lon > self.max_lon && lon < self.min_lon)
        } else {
            lon >= self.min_lon && lon <= self.max_lon
        }
    }

    /// `LatLon.isIn(Area)` for `Bounds.asRect()`: `Area.contains` is half-open on the
    /// maximum edges (min inclusive, max exclusive).
    pub fn area_contains(&self, lon: f64, lat: f64) -> bool {
        if lat < self.min_lat || lat >= self.max_lat {
            return false;
        }
        if self.crosses_180th_meridian() {
            !(lon > self.max_lon && lon < self.min_lon)
        } else {
            lon >= self.min_lon && lon < self.max_lon
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct DataSet {
    /// Insertion order, which is the order JOSM visits primitives in.
    pub nodes: Vec<Node>,
    pub ways: Vec<Way>,
    pub relations: Vec<Relation>,
    /// The data source bounds (`<bounds>`); `None` when the file has none.
    pub bounds: Option<Bounds>,
    /// id → position indexes, filled by [`DataSet::rebuild_indexes`] after loading.
    /// Hand-built sets leave them empty and the lookups fall back to a scan.
    pub node_ids: std::collections::HashMap<i64, usize>,
    pub way_ids: std::collections::HashMap<i64, usize>,
    pub relation_ids: std::collections::HashMap<i64, usize>,
    /// Reverse member indexes, built on first use by [`DataSet::referrers`].
    pub referrers: std::sync::OnceLock<Referrers>,
}

/// Which primitives reference each primitive, in dataset order.
#[derive(Clone, Debug, Default)]
pub struct Referrers {
    pub node_ways: std::collections::HashMap<i64, Vec<i64>>,
    pub node_relations: std::collections::HashMap<i64, Vec<i64>>,
    pub way_relations: std::collections::HashMap<i64, Vec<i64>>,
    pub relation_relations: std::collections::HashMap<i64, Vec<i64>>,
}

impl DataSet {
    /// Builds the id indexes. The validator looks primitives up in nested loops, and a
    /// linear scan per lookup turns those loops quadratic (hours on a country extract).
    pub fn rebuild_indexes(&mut self) {
        self.node_ids = self
            .nodes
            .iter()
            .enumerate()
            .map(|(index, node)| (node.id, index))
            .collect();
        self.way_ids = self
            .ways
            .iter()
            .enumerate()
            .map(|(index, way)| (way.id, index))
            .collect();
        self.relation_ids = self
            .relations
            .iter()
            .enumerate()
            .map(|(index, relation)| (relation.id, index))
            .collect();
    }

    pub fn node(&self, id: i64) -> Option<&Node> {
        if self.node_ids.is_empty() {
            return self.nodes.iter().find(|n| n.id == id);
        }
        self.node_ids.get(&id).map(|index| &self.nodes[*index])
    }

    /// The position of a node in `nodes`, using the index when it has been built.
    pub fn node_position(&self, id: i64) -> Option<usize> {
        if self.node_ids.is_empty() {
            return self.nodes.iter().position(|node| node.id == id);
        }
        self.node_ids.get(&id).copied()
    }

    pub fn way(&self, id: i64) -> Option<&Way> {
        if self.way_ids.is_empty() {
            return self.ways.iter().find(|w| w.id == id);
        }
        self.way_ids.get(&id).map(|index| &self.ways[*index])
    }

    pub fn relation(&self, id: i64) -> Option<&Relation> {
        if self.relation_ids.is_empty() {
            return self.relations.iter().find(|r| r.id == id);
        }
        self.relation_ids
            .get(&id)
            .map(|index| &self.relations[*index])
    }

    /// The reverse member indexes. The MapCSS validator asks for a primitive's referrers
    /// once per rule and primitive; scanning the whole dataset each time is quadratic.
    pub fn referrers(&self) -> &Referrers {
        self.referrers.get_or_init(|| {
            let mut referrers = Referrers::default();
            for way in &self.ways {
                for node in &way.nodes {
                    referrers.node_ways.entry(*node).or_default().push(way.id);
                }
            }
            for relation in &self.relations {
                for (kind, id, _) in &relation.members {
                    let map = match kind.as_str() {
                        "node" => &mut referrers.node_relations,
                        "way" => &mut referrers.way_relations,
                        "relation" => &mut referrers.relation_relations,
                        _ => continue,
                    };
                    map.entry(*id).or_default().push(relation.id);
                }
            }
            referrers
        })
    }
}

impl Way {
    pub fn is_closed(&self) -> bool {
        self.nodes.len() >= 3 && self.nodes.first() == self.nodes.last()
    }

    /// JOSM's `Way.isArea()`: a closed way of at least four nodes with at least three
    /// distinct nodes. This is purely geometric.
    pub fn is_area(&self) -> bool {
        if self.nodes.len() < 4 || !self.is_closed() {
            return false;
        }
        let first = self.nodes[0];
        let mut distinct: Option<i64> = None;
        for &id in &self.nodes[1..self.nodes.len() - 1] {
            if id == first {
                continue;
            }
            match distinct {
                None => distinct = Some(id),
                Some(d) if d != id => return true,
                Some(_) => {}
            }
        }
        false
    }

    /// The area keys of JOSM's default map style, as far as the GeoJSON writer's
    /// `ElemStyles.hasAreaElemStyle` matters here. Full map-style evaluation belongs to a
    /// later wave; this covers the way-backed features the validator emits.
    pub fn has_area_style(&self) -> bool {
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
            "boundary",
        ];
        if self.tags.get("area").is_some_and(|v| v == "no") {
            return false;
        }
        // The default style only paints these waterway values as areas.
        let waterway_area = matches!(
            self.tags.get("waterway"),
            Some("boatyard") | Some("dam") | Some("dock") | Some("fuel") | Some("riverbank")
        );
        AREA_KEYS.iter().any(|key| self.tags.contains_key(key)) || waterway_area
    }

    /// `OsmPrimitive.hasAreaTags()`: the primitive semantically concerns an area.
    pub fn has_area_tags(&self) -> bool {
        const AREA_KEYS: &[&str] = &[
            "building",
            "landuse",
            "amenity",
            "shop",
            "building:part",
            "boundary",
            "historic",
            "place",
            "area:highway",
        ];
        const NATURAL_AREA_VALUES: &[&str] = &[
            "water",
            "wood",
            "scrub",
            "wetland",
            "grassland",
            "heath",
            "rock",
            "bare_rock",
            "sand",
            "beach",
            "scree",
            "bay",
            "glacier",
            "shingle",
            "fell",
            "reef",
            "stone",
            "mud",
            "landslide",
            "sinkhole",
            "crevasse",
            "desert",
        ];
        const LEISURE_NON_AREA_VALUES: &[&str] = &["picnic_table", "slipway", "firepit"];
        AREA_KEYS.iter().any(|key| self.tags.contains_key(key))
            || self.tags.get("area") == Some("yes")
            || self.tags.get("waterway") == Some("riverbank")
            || matches!(
                self.tags.get("highway"),
                Some("rest_area") | Some("services") | Some("platform")
            )
            || self.tags.get("railway") == Some("platform")
            || self
                .tags
                .get("leisure")
                .is_some_and(|value| !LEISURE_NON_AREA_VALUES.contains(&value))
            || self
                .tags
                .get("natural")
                .is_some_and(|value| NATURAL_AREA_VALUES.contains(&value))
            || self.tags.get("aeroway") == Some("aerodrome")
    }
}

/// Opens an OSM file through the `rosm-core` format reader (`rosm_core::formats`):
/// transparent gzip/bzip2 and OSM XML or PBF by content, keeping the document
/// order of primitives because the validator visits them in file order. The
/// `<bounds>` element is read here too: the core model carries the source
/// bounds, but the validator wants them even from a partially parsed document.
pub fn open_file(path: &Path) -> io::Result<DataSet> {
    let bytes = rosm_core::formats::read_file(path)?;
    let (data, order) = rosm_core::formats::parse_osm_ordered(&bytes)
        .map_err(|reason| io::Error::new(io::ErrorKind::InvalidData, reason))?;
    let mut out = from_core(&data, &order);
    out.rebuild_indexes();
    out.bounds = parse_bounds(&String::from_utf8_lossy(&bytes)).or_else(|| {
        data.bounds.map(|bounds| Bounds {
            min_lat: bounds.min_lat,
            min_lon: bounds.min_lon,
            max_lat: bounds.max_lat,
            max_lon: bounds.max_lon,
        })
    });
    Ok(out)
}

/// Reads the first `<bounds>` element's `minlat`/`minlon`/`maxlat`/`maxlon` attributes.
fn parse_bounds(text: &str) -> Option<Bounds> {
    let start = text.find("<bounds")?;
    let rest = &text[start + "<bounds".len()..];
    let end = rest.find('>')?;
    let tag = &rest[..end];
    Some(Bounds {
        min_lat: attribute(tag, "minlat")?,
        min_lon: attribute(tag, "minlon")?,
        max_lat: attribute(tag, "maxlat")?,
        max_lon: attribute(tag, "maxlon")?,
    })
}

fn attribute(tag: &str, name: &str) -> Option<f64> {
    let mut search = 0;
    while let Some(position) = tag[search..].find(name) {
        let position = search + position;
        let starts_word = position == 0 || tag.as_bytes()[position - 1].is_ascii_whitespace();
        let after = tag[position + name.len()..].trim_start();
        if starts_word && after.starts_with('=') {
            let value = after[1..].trim_start();
            let quote = value.chars().next()?;
            if quote == '\'' || quote == '"' {
                let end = value[1..].find(quote)?;
                return value[1..1 + end].parse().ok();
            }
        }
        search = position + name.len();
    }
    None
}

fn from_core(data: &rosm_core::model::DataSet, order: &[rosm_core::xml::PrimitiveRef]) -> DataSet {
    use rosm_core::xml::PrimitiveRef;
    let mut out = DataSet::default();
    for reference in order {
        match *reference {
            PrimitiveRef::Node(id) => {
                if let Some(node) = data.node(id) {
                    out.nodes.push(Node {
                        id,
                        lon: node.lon,
                        lat: node.lat,
                        tags: tags_from_core(&node.tags),
                    });
                }
            }
            PrimitiveRef::Way(id) => {
                if let Some(way) = data.way(id) {
                    out.ways.push(Way {
                        id,
                        nodes: way.nodes.clone(),
                        tags: tags_from_core(&way.tags),
                    });
                }
            }
            PrimitiveRef::Relation(id) => {
                if let Some(relation) = data.relation(id) {
                    out.relations.push(Relation {
                        id,
                        members: relation
                            .members
                            .iter()
                            .map(|member| (member.kind.clone(), member.id, member.role.clone()))
                            .collect(),
                        tags: tags_from_core(&relation.tags),
                    });
                }
            }
        }
    }
    out
}

fn tags_from_core(tags: &rosm_core::model::Tags) -> Tags {
    let mut out = Tags::new();
    for (key, value) in tags.iter() {
        out.put(key, value);
    }
    out
}

/// Builds a node-id index once, for callers that look up many nodes.
#[allow(dead_code)]
pub fn node_index(ds: &DataSet) -> std::collections::HashMap<i64, usize> {
    ds.nodes
        .iter()
        .enumerate()
        .map(|(i, node)| (node.id, i))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_str(text: &str) -> DataSet {
        let (data, order) = rosm_core::xml::parse_str_ordered(text);
        from_core(&data, &order)
    }

    #[test]
    fn converts_nodes_ways_and_tags_in_order() {
        let ds = parse_str(
            r#"<?xml version='1.0'?><osm version='0.6'>
              <node id='-1' lat='1.5' lon='2.5'><tag k='name' v='a'/><tag k='ref' v='b'/></node>
              <way id='-2'><nd ref='-1'/><nd ref='-3'/><tag k='building' v='yes'/></way>
            </osm>"#,
        );
        assert_eq!(ds.nodes.len(), 1);
        assert_eq!(ds.nodes[0].lat, 1.5);
        assert_eq!(
            ds.nodes[0].tags.iter().collect::<Vec<_>>(),
            vec![("name", "a"), ("ref", "b")]
        );
        assert_eq!(ds.ways[0].nodes, vec![-1, -3]);
        assert!(ds.ways[0].tags.get("building") == Some("yes"));
    }

    #[test]
    fn decodes_entities_through_the_core_reader() {
        let ds = parse_str(
            "<osm><node id='1' lat='1' lon='2'><tag k='name' v='a&amp;b&#65;&#x42;'/></node></osm>",
        );
        assert_eq!(ds.nodes[0].tags.get("name"), Some("a&bAB"));
    }

    #[test]
    fn parses_bounds_attributes() {
        let bounds = parse_bounds(
            r#"<osm><bounds minlat='-22.95' minlon='-42.59' maxlat='-22.93' maxlon='-42.58' origin='JOSM'/></osm>"#,
        )
        .unwrap();
        assert_eq!(
            bounds,
            Bounds {
                min_lat: -22.95,
                min_lon: -42.59,
                max_lat: -22.93,
                max_lon: -42.58,
            }
        );
        assert!(parse_bounds("<osm><node id='1'/></osm>").is_none());
        assert!(parse_bounds("<bounds minlat='1'/>").is_none());
    }

    #[test]
    fn bounds_containment_is_inclusive_but_area_is_half_open() {
        let bounds = Bounds {
            min_lat: 0.0,
            min_lon: 0.0,
            max_lat: 10.0,
            max_lon: 10.0,
        };
        assert!(bounds.contains(5.0, 5.0));
        assert!(bounds.contains(10.0, 10.0));
        assert!(!bounds.contains(-0.1, 5.0));
        // `Area.contains` excludes the maximum edges.
        assert!(bounds.area_contains(0.0, 0.0));
        assert!(!bounds.area_contains(10.0, 5.0));
        assert!(!bounds.area_contains(5.0, 10.0));
    }
}
