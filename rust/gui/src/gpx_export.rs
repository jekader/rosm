//! GPX export: OSM data layers and relations to GPX 1.1, and the dialog state.
//!
//! GPX has native elements for a name, a description and a time; everything
//! else an OSM object carries rides in `<extensions><rosm:tag k=… v=… />`,
//! which the GPX reader keeps as [`rosm_core::gpx::GpxTrack::tags`] and
//! [`rosm_core::gpx::GpxWaypoint::tags`]. The document is written by
//! [`rosm_core::gpx::write_string`], so an exported file reads back through the
//! same parser as an imported one.
//!
//! A data layer exports every live node as a waypoint and every live way as a
//! track with one segment. A relation exports one track: its member ways in
//! member order, joined into one segment per contiguous way chain (a way whose
//! first or last node continues the chain is appended or reversed), with the
//! relation name as the track name.

use std::path::Path;

use rosm_core::gpx::{Gpx, GpxPoint, GpxTrack, GpxWaypoint};
use rosm_core::model::{DataSet, Node, Relation, Tags, Way};

use crate::app::RosmApp;

/// Where the Export GPX dialog takes its data from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GpxExportSource {
    /// The active OSM data layer, converted to tracks and waypoints.
    #[default]
    ActiveDataLayer,
    /// One GPX layer, written unchanged.
    GpxLayer(usize),
}

/// The Export GPX dialog's state.
#[derive(Default)]
pub struct GpxExportState {
    pub open: bool,
    pub source: GpxExportSource,
    pub path: String,
    pub error: Option<String>,
}

/// The GPX point of an OSM node, keeping its timestamp when it has one.
fn point(node: &Node) -> GpxPoint {
    GpxPoint {
        lat: node.lat,
        lon: node.lon,
        elevation: None,
        time: node
            .meta
            .timestamp
            .as_deref()
            .and_then(rosm_core::gpx::parse_time)
            .or_else(|| {
                node.tags
                    .get("time")
                    .and_then(rosm_core::gpx::parse_time)
            }),
    }
}

fn tag_pairs(tags: &Tags) -> Vec<(String, String)> {
    tags.iter()
        .map(|(key, value)| (key.to_owned(), value.to_owned()))
        .collect()
}

fn name_of(tags: &Tags) -> Option<String> {
    tags.get("name")
        .filter(|name| !name.trim().is_empty())
        .map(str::to_owned)
}

fn desc_of(tags: &Tags) -> Option<String> {
    tags.get("description")
        .or_else(|| tags.get("desc"))
        .filter(|desc| !desc.trim().is_empty())
        .map(str::to_owned)
}

/// The points of a way, in node order, skipping nodes that are not in the data
/// or have been deleted.
fn way_points(data: &DataSet, way: &Way) -> Vec<GpxPoint> {
    way.nodes
        .iter()
        .filter_map(|id| data.node(*id))
        .filter(|node| !node.deleted)
        .map(point)
        .collect()
}

fn waypoint(node: &Node) -> GpxWaypoint {
    GpxWaypoint {
        lat: node.lat,
        lon: node.lon,
        name: name_of(&node.tags),
        desc: desc_of(&node.tags),
        time: point(node).time,
        tags: tag_pairs(&node.tags),
    }
}

/// A whole data layer as GPX: every live node is a waypoint and every live way
/// a track with one segment.
pub fn data_to_gpx(data: &DataSet) -> Gpx {
    let mut gpx = Gpx::default();
    for node in data.nodes.values().filter(|node| !node.deleted) {
        gpx.waypoints.push(waypoint(node));
    }
    for way in data.ways.values().filter(|way| !way.deleted) {
        gpx.tracks.push(GpxTrack {
            name: name_of(&way.tags),
            desc: desc_of(&way.tags),
            tags: tag_pairs(&way.tags),
            segments: vec![way_points(data, way)],
        });
    }
    gpx
}

/// Joins the member ways into segments: a way that starts or ends where the
/// current chain ends is appended (reversed when needed), otherwise a new
/// chain starts. Closed rings therefore stay one segment each.
fn way_chain_segments(data: &DataSet, ways: &[&Way]) -> Vec<Vec<GpxPoint>> {
    let mut segments = Vec::new();
    let mut current: Vec<GpxPoint> = Vec::new();
    for way in ways {
        let mut points = way_points(data, way);
        if points.is_empty() {
            continue;
        }
        if current.is_empty() {
            current = points;
            continue;
        }
        let last = *current.last().expect("non-empty");
        let same = |a: &GpxPoint, b: &GpxPoint| a.lat == b.lat && a.lon == b.lon;
        if same(&points[0], &last) {
            current.extend(points.into_iter().skip(1));
        } else if same(points.last().expect("non-empty"), &last) {
            points.reverse();
            current.extend(points.into_iter().skip(1));
        } else {
            segments.push(std::mem::take(&mut current));
            current = points;
        }
    }
    if !current.is_empty() {
        segments.push(current);
    }
    segments
}

/// One relation as GPX: one track with the relation's name (or a clear
/// fallback), its tags as extensions and its member ways chained into
/// segments. Member nodes are waypoints so a route's stops are not lost.
pub fn relation_to_gpx(data: &DataSet, relation: &Relation) -> Gpx {
    let name = name_of(&relation.tags)
        .unwrap_or_else(|| format!("Relation {}", relation.id));
    let ways: Vec<&Way> = relation
        .members
        .iter()
        .filter(|member| member.kind == "way")
        .filter_map(|member| data.way(member.id))
        .filter(|way| !way.deleted)
        .collect();
    let mut gpx = Gpx::default();
    for member in &relation.members {
        if member.kind == "node"
            && let Some(node) = data.node(member.id)
            && !node.deleted
        {
            gpx.waypoints.push(waypoint(node));
        }
    }
    gpx.tracks.push(GpxTrack {
        name: Some(name),
        desc: desc_of(&relation.tags),
        tags: tag_pairs(&relation.tags),
        segments: way_chain_segments(data, &ways),
    });
    gpx
}

impl RosmApp {
    /// The Export GPX dialog's default path: the active layer's name next to
    /// its source file.
    fn default_gpx_export_path(&self) -> String {
        let stem = self
            .data_layers
            .active_layer()
            .map(|layer| save_file_stem(&layer.name))
            .or_else(|| {
                self.source
                    .as_ref()
                    .and_then(|path| path.file_stem())
                    .map(|stem| save_file_stem(&stem.to_string_lossy()))
            })
            .unwrap_or_else(|| "export".to_owned());
        let directory = self
            .source
            .as_ref()
            .and_then(|path| path.parent())
            .map(Path::to_path_buf)
            .unwrap_or_else(|| Path::new(".").to_path_buf());
        directory
            .join(format!("{stem}.gpx"))
            .display()
            .to_string()
    }

    /// File → Export GPX…: opens the dialog on the active data layer.
    pub fn open_gpx_export(&mut self) {
        self.gpx_export.open = true;
        self.gpx_export.error = None;
        if self.gpx_export.path.trim().is_empty() {
            self.gpx_export.path = self.default_gpx_export_path();
        }
        self.shell
            .set_status(self.shell.t("Export the active layer or a GPX layer"));
    }

    /// Opens the save selector for the Export GPX dialog's path.
    pub fn pick_gpx_export_file(&mut self) {
        self.prepare_file_dialog(crate::app::FileDialogTarget::ExportGpx);
        self.file_dialog.save_file();
    }

    /// Opens the save selector for a relation editor's Export GPX button.
    pub fn pick_relation_gpx_file(&mut self, relation: i64) {
        self.prepare_file_dialog(crate::app::FileDialogTarget::ExportRelationGpx(relation));
        self.file_dialog.save_file();
    }

    /// Writes `source` to `path` as GPX. A GPX layer keeps its own data; a data
    /// layer is converted from the active editor state.
    pub fn export_gpx_source_to(
        &mut self,
        source: GpxExportSource,
        path: &Path,
    ) -> Result<(), String> {
        match source {
            GpxExportSource::ActiveDataLayer => {
                let gpx = data_to_gpx(&self.editor.data);
                rosm_core::gpx::write_file(path, &gpx)
                    .map_err(|error| format!("Could not export {}: {error}", path.display()))
            }
            GpxExportSource::GpxLayer(index) => self.layers.save_gpx_layer_to(index, path),
        }
    }

    /// The dialog's Export button: writes the chosen source and closes the
    /// dialog on success.
    pub fn export_gpx(&mut self) -> Result<(), String> {
        let path = std::path::PathBuf::from(self.gpx_export.path.trim());
        if path.as_os_str().is_empty() {
            return Err(self.shell.t("Enter a GPX file path").to_owned());
        }
        let source = self.gpx_export.source;
        self.export_gpx_source_to(source, &path)?;
        self.gpx_export.open = false;
        self.gpx_export.error = None;
        self.shell
            .set_status(self.shell.tf("Exported GPX to {0}", &[&path.display()]));
        Ok(())
    }

    /// Exports one relation as GPX (the relation editor's Export GPX…).
    pub fn export_relation_gpx(&mut self, relation: i64, path: &Path) -> Result<(), String> {
        let gpx = {
            let data = &self.editor.data;
            let relation = data
                .relation(relation)
                .ok_or_else(|| format!("Relation {relation} is not in the data"))?;
            relation_to_gpx(data, relation)
        };
        rosm_core::gpx::write_file(path, &gpx)
            .map_err(|error| format!("Could not export {}: {error}", path.display()))?;
        self.shell
            .set_status(self.shell.tf("Exported GPX to {0}", &[&path.display()]));
        Ok(())
    }
}

/// A safe file-name stem: letters, digits, `-` and `_` kept, everything else
/// replaced by `_`.
pub fn save_file_stem(name: &str) -> String {
    let stem: String = name
        .chars()
        .map(|ch| {
            if ch.is_alphanumeric() || ch == '-' || ch == '_' {
                ch
            } else {
                '_'
            }
        })
        .collect();
    if stem.is_empty() {
        "layer".to_owned()
    } else {
        stem
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data() -> DataSet {
        rosm_core::xml::parse_str(
            r#"<osm version='0.6'>
              <node id='1' lat='52.90' lon='8.40'><tag k='name' v='A'/><tag k='amenity' v='bench'/></node>
              <node id='2' lat='52.91' lon='8.41'/>
              <node id='3' lat='52.92' lon='8.42'/>
              <node id='4' lat='52.93' lon='8.43'/>
              <node id='5' lat='52.94' lon='8.44'/>
              <way id='10'><nd ref='1'/><nd ref='2'/><tag k='highway' v='path'/><tag k='name' v='First'/></way>
              <way id='11'><nd ref='2'/><nd ref='3'/><tag k='highway' v='path'/></way>
              <way id='12'><nd ref='4'/><nd ref='5'/></way>
              <relation id='30'><member type='way' ref='10' role=''/><member type='way' ref='11' role=''/><tag k='type' v='route'/><tag k='route' v='hiking'/><tag k='name' v='The route'/></relation>
              <relation id='31'><member type='way' ref='12' role='outer'/><tag k='type' v='multipolygon'/></relation>
              <relation id='32'><member type='way' ref='10' role=''/><member type='way' ref='12' role=''/><tag k='type' v='route'/></relation>
            </osm>"#,
        )
    }

    fn points(gpx: &Gpx) -> Vec<(f64, f64)> {
        gpx.tracks
            .iter()
            .flat_map(|track| track.segments.iter().flatten())
            .map(|point| (point.lat, point.lon))
            .chain(
                gpx.routes
                    .iter()
                    .flat_map(|route| route.points.iter())
                    .map(|point| (point.lat, point.lon)),
            )
            .chain(gpx.waypoints.iter().map(|wpt| (wpt.lat, wpt.lon)))
            .collect()
    }

    #[test]
    fn a_data_layer_exports_nodes_as_waypoints_and_ways_as_tracks() {
        let data = data();
        let gpx = data_to_gpx(&data);
        let live_nodes = data.nodes.values().filter(|node| !node.deleted).count();
        let live_ways = data.ways.values().filter(|way| !way.deleted).count();
        assert_eq!(gpx.waypoints.len(), live_nodes);
        assert_eq!(gpx.tracks.len(), live_ways);
        assert!(gpx.tracks.iter().all(|track| track.segments.len() == 1));

        // Tags ride in extensions; name uses the native GPX element.
        let node = data.node(1).unwrap();
        let exported = gpx
            .waypoints
            .iter()
            .find(|wpt| (wpt.lat, wpt.lon) == (node.lat, node.lon))
            .expect("every node is exported");
        assert_eq!(exported.name.as_deref(), Some("A"));
        assert!(
            exported
                .tags
                .iter()
                .any(|(k, v)| k == "amenity" && v == "bench")
        );
        let way = data.way(10).unwrap();
        let track = gpx
            .tracks
            .iter()
            .find(|track| track.name.as_deref() == Some("First"))
            .expect("the way is a track");
        assert_eq!(track.desc, None);
        assert!(
            track
                .tags
                .iter()
                .any(|(k, v)| k == "highway" && v == "path")
        );
        assert_eq!(track.segments[0].len(), way.nodes.len());
    }

    #[test]
    fn an_exported_data_layer_round_trips_through_the_gpx_reader() {
        let data = data();
        let gpx = data_to_gpx(&data);
        let text = rosm_core::gpx::write_string(&gpx);
        assert!(text.contains("version='1.1'"), "{text}");
        assert!(text.contains("creator='ROSM'"), "{text}");
        assert!(text.contains("<bounds "), "{text}");
        assert!(text.contains("xmlns:rosm="), "{text}");
        assert_well_formed(&text);
        let read = rosm_core::gpx::parse(&text);
        assert_eq!(read, gpx, "the writer and the reader agree");
        assert_eq!(points(&read), points(&gpx));
        let node = data.node(1).unwrap();
        let waypoint = read
            .waypoints
            .iter()
            .find(|wpt| (wpt.lat, wpt.lon) == (node.lat, node.lon))
            .unwrap();
        assert_eq!(waypoint.name.as_deref(), Some("A"));
        assert!(
            waypoint
                .tags
                .iter()
                .any(|(k, v)| k == "amenity" && v == "bench")
        );
    }

    /// A small well-formedness check: every element closes in order. Attribute
    /// values are XML-escaped by the writer, so a raw `>` only ends a tag.
    fn assert_well_formed(text: &str) {
        let mut stack: Vec<&str> = Vec::new();
        let mut rest = text;
        while let Some(start) = rest.find('<') {
            rest = &rest[start + 1..];
            if rest.starts_with('?') || rest.starts_with('!') {
                let end = rest.find('>').expect("declaration ends");
                rest = &rest[end + 1..];
                continue;
            }
            let closing = rest.starts_with('/');
            if closing {
                rest = &rest[1..];
            }
            let end = rest.find('>').expect("tag ends");
            let tag = &rest[..end];
            rest = &rest[end + 1..];
            let self_closing = tag.ends_with('/');
            let name = tag
                .trim_end_matches('/')
                .split_whitespace()
                .next()
                .expect("tag has a name");
            if closing {
                assert_eq!(stack.pop(), Some(name), "closing {name} out of order");
            } else if !self_closing {
                stack.push(name);
            }
        }
        assert!(stack.is_empty(), "unclosed elements: {stack:?}");
    }

    #[test]
    fn a_gpx_layer_exports_its_own_data_unchanged() {
        let mut app = RosmApp::new(DataSet::default());
        let gpx = Gpx {
            tracks: vec![GpxTrack {
                name: Some("track".to_owned()),
                desc: Some("a track".to_owned()),
                tags: vec![("type".to_owned(), "hiking".to_owned())],
                segments: vec![vec![GpxPoint {
                    lat: 52.9,
                    lon: 8.4,
                    elevation: Some(12.0),
                    time: Some(0),
                }]],
            }],
            routes: Vec::new(),
            waypoints: vec![GpxWaypoint {
                lat: 52.91,
                lon: 8.41,
                name: Some("start".to_owned()),
                desc: None,
                time: None,
                tags: vec![("amenity".to_owned(), "bench".to_owned())],
            }],
        };
        app.layers
            .items
            .push(crate::layers::Layer::Gpx(crate::layers::GpxLayer::from_gpx(
                "track.gpx",
                gpx.clone(),
            )));
        let dir = std::env::temp_dir().join(format!(
            "rosm-gui-gpx-export-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("layer.gpx");
        app.export_gpx_source_to(GpxExportSource::GpxLayer(0), &path)
            .unwrap();
        assert_eq!(rosm_core::gpx::read_file(&path).unwrap(), gpx);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_route_relation_exports_its_member_ways_in_order_as_one_chain() {
        let data = data();
        let relation = data.relation(30).unwrap();
        let gpx = relation_to_gpx(&data, relation);
        assert_eq!(gpx.tracks.len(), 1);
        let track = &gpx.tracks[0];
        assert_eq!(track.name.as_deref(), Some("The route"));
        assert!(
            track.tags.iter().any(|(k, v)| k == "route" && v == "hiking"),
            "the relation tags are extensions"
        );
        // Ways 10 [1,2] and 11 [2,3] are contiguous: one segment, 1-2-3.
        assert_eq!(track.segments.len(), 1);
        let coords: Vec<(f64, f64)> = track.segments[0]
            .iter()
            .map(|point| (point.lat, point.lon))
            .collect();
        let expected: Vec<(f64, f64)> = [1, 2, 3]
            .into_iter()
            .map(|id| {
                let node = data.node(id).unwrap();
                (node.lat, node.lon)
            })
            .collect();
        assert_eq!(coords, expected);
    }

    #[test]
    fn a_gap_starts_a_new_segment_and_a_non_route_relation_gets_a_clear_name() {
        let data = data();
        // Ways 10 [1,2] and 12 [4,5] do not touch.
        let gpx = relation_to_gpx(&data, data.relation(32).unwrap());
        let track = &gpx.tracks[0];
        assert_eq!(track.segments.len(), 2);
        assert_eq!(
            track.name.as_deref(),
            Some("Relation 32"),
            "an unnamed relation still has a clear name"
        );
        assert!(!track.segments[0].is_empty() && !track.segments[1].is_empty());

        let gpx = relation_to_gpx(&data, data.relation(31).unwrap());
        let track = &gpx.tracks[0];
        assert_eq!(track.name.as_deref(), Some("Relation 31"));
        assert!(track.segments.iter().any(|segment| !segment.is_empty()));
    }
}
