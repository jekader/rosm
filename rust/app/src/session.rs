#![allow(dead_code)] // the headless app has no CLI command for sessions yet

//! Headless port of JOSM's `io/session` for OSM data layers: reads and writes `.jos`
//! (XML) and `.joz` (zip) session files.
//!
//! A session file describes the layer stack, the viewport and the projection. The
//! headless app has no GUI layers, so only `osm-data` layers are imported (as
//! [`rosm_core::model::DataSet`]s); other layer types are skipped like JOSM skips layer
//! types without an importer. The writer emits JOSM's XML layout for OSM layers, with
//! included data files in `.joz` archives (`layers/NN/data.osm`).

use std::io;
use std::path::{Path, PathBuf};

use rosm_core::model::DataSet;

use crate::xmltree::{Element, parse_xml};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Viewport {
    pub center_lat: f64,
    pub center_lon: f64,
    pub meter_per_pixel: f64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProjectionChoice {
    pub id: String,
    pub parameters: Vec<String>,
    pub code: Option<String>,
}

#[derive(Clone, Debug)]
pub struct SessionLayer {
    pub index: usize,
    pub name: String,
    pub visible: bool,
    pub opacity: f64,
    pub layer_type: String,
    pub version: String,
    /// The `<file>` reference: a path/URI for `.jos`, a zip entry for `.joz`.
    pub file: String,
    /// The OSM data, for imported `osm-data` layers.
    pub data: Option<DataSet>,
}

#[derive(Clone, Debug, Default)]
pub struct Session {
    pub viewport: Option<Viewport>,
    pub projection: Option<ProjectionChoice>,
    /// Zero-based index of the active layer (`layers active=` is one-based).
    pub active: Option<usize>,
    pub layers: Vec<SessionLayer>,
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.to_string())
}

fn child<'a>(element: &'a Element, name: &str) -> Option<&'a Element> {
    element.children.iter().find(|child| child.name == name)
}

fn parse_f64(element: Option<&Element>, attribute: &str) -> Option<f64> {
    element?.attr(attribute)?.parse().ok()
}

/// Reads a `.jos` or `.joz` session file. OSM data layers referenced by the session are
/// loaded from disk or from the archive.
pub fn read_file(path: &Path) -> io::Result<Session> {
    let bytes = std::fs::read(path)?;
    let zipped =
        path.extension().is_some_and(|extension| extension == "joz") || bytes.starts_with(b"PK");
    if zipped {
        read_zip(&bytes, path.parent())
    } else {
        let text = String::from_utf8_lossy(&bytes);
        let directory = path.parent().map(Path::to_path_buf).unwrap_or_default();
        read_jos(&text, &|file| read_layer_file(&directory, file))
    }
}

fn read_zip(bytes: &[u8], directory: Option<&Path>) -> io::Result<Session> {
    let archive = crate::zip::ZipArchive::read(bytes).map_err(|error| invalid(&error))?;
    let session_bytes = archive
        .read_entry(bytes, "session.jos")
        .map_err(|error| invalid(&error))?;
    let text = String::from_utf8_lossy(&session_bytes);
    let directory = directory.map(Path::to_path_buf).unwrap_or_default();
    read_jos(&text, &|file| {
        if let Some(relative) = file.strip_prefix("../") {
            return std::fs::read(directory.join(relative));
        }
        archive
            .read_entry(bytes, file)
            .map_err(|error| invalid(&error))
    })
}

fn read_layer_file(directory: &Path, file: &str) -> io::Result<Vec<u8>> {
    let path = file_uri_to_path(file);
    let path = if path.is_absolute() {
        path
    } else {
        directory.join(path)
    };
    std::fs::read(&path).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("File '{}' does not exist.", path.display()),
        )
    })
}

/// Strips a `file:` URI scheme (both `file:/x` and `file:///x` forms).
fn file_uri_to_path(file: &str) -> PathBuf {
    let Some(rest) = file.strip_prefix("file:") else {
        return PathBuf::from(file);
    };
    let rest = rest.strip_prefix("//").unwrap_or(rest);
    // `file://localhost/x` keeps a host part; sessions in practice use empty hosts.
    PathBuf::from(rest)
}

/// Parses a session XML document. `resolve` returns the bytes of a referenced layer file.
pub fn read_jos(text: &str, resolve: &dyn Fn(&str) -> io::Result<Vec<u8>>) -> io::Result<Session> {
    let root = parse_xml(text).ok_or_else(|| invalid("malformed session XML"))?;
    if root.name != "josm-session" {
        return Err(invalid(&format!(
            "Unexpected root element '{}' in session file",
            root.name
        )));
    }
    if root.attr("version") != Some("0.1") {
        return Err(invalid(&format!(
            "Version '{}' of session file is not supported. Expected: 0.1",
            root.attr("version").unwrap_or("")
        )));
    }
    let mut session = Session::default();
    if let Some(viewport) = child(&root, "viewport") {
        let center = child(viewport, "center");
        let scale = child(viewport, "scale");
        if let (Some(lat), Some(lon), Some(meter_per_pixel)) = (
            parse_f64(center, "lat"),
            parse_f64(center, "lon"),
            parse_f64(scale, "meter-per-pixel"),
        ) {
            session.viewport = Some(Viewport {
                center_lat: lat,
                center_lon: lon,
                meter_per_pixel,
            });
        }
    }
    if let Some(projection) = child(&root, "projection") {
        let mut choice = ProjectionChoice::default();
        if let Some(choice_element) = child(projection, "projection-choice") {
            choice.id = child(choice_element, "id")
                .map(|id| id.text.trim().to_string())
                .unwrap_or_default();
            if let Some(parameters) = child(choice_element, "parameters") {
                choice.parameters = parameters
                    .children
                    .iter()
                    .filter(|parameter| parameter.name == "param")
                    .map(|parameter| parameter.text.trim().to_string())
                    .collect();
            }
        }
        choice.code = child(projection, "code").map(|code| code.text.trim().to_string());
        session.projection = Some(choice);
    }
    let Some(layers) = child(&root, "layers") else {
        return Ok(session);
    };
    if let Some(active) = layers
        .attr("active")
        .and_then(|active| active.parse::<usize>().ok())
    {
        session.active = Some(active.saturating_sub(1));
    }
    for layer in &layers.children {
        if layer.name != "layer" {
            continue;
        }
        let layer_type = layer.attr("type").unwrap_or("").to_string();
        if layer_type != "osm-data" {
            // No importer for this layer type in the headless port.
            continue;
        }
        let version = layer.attr("version").unwrap_or("").to_string();
        if version != "0.1" {
            return Err(invalid(&format!(
                "Version '{version}' of meta data for osm data layer is not supported. Expected: 0.1"
            )));
        }
        let index = layer
            .attr("index")
            .and_then(|index| index.parse().ok())
            .unwrap_or(session.layers.len() + 1);
        let name = layer.attr("name").unwrap_or("").to_string();
        let visible = layer.attr("visible") != Some("false");
        let opacity = layer
            .attr("opacity")
            .and_then(|opacity| opacity.parse().ok())
            .unwrap_or(1.0);
        let file = child(layer, "file")
            .map(|file| file.text.trim().to_string())
            .unwrap_or_default();
        if file.is_empty() {
            return Err(invalid(&format!(
                "File name expected for layer no. {index}"
            )));
        }
        let bytes = resolve(&file)?;
        let data = rosm_core::xml::parse_str(&String::from_utf8_lossy(&bytes));
        session.layers.push(SessionLayer {
            index,
            name,
            visible,
            opacity,
            layer_type,
            version,
            file,
            data: Some(data),
        });
    }
    Ok(session)
}

/// Writes a session to a `.jos` or `.joz` file. For `.jos`, OSM layers must carry a
/// `<file>` reference; for `.joz`, layer data is written into the archive.
pub fn write_file(session: &Session, path: &Path) -> io::Result<()> {
    let zipped = path.extension().is_some_and(|extension| extension == "joz");
    if zipped {
        let mut files = Vec::new();
        let mut layer_files = Vec::new();
        for (position, layer) in session.layers.iter().enumerate() {
            match &layer.data {
                Some(data) => {
                    let name = format!("layers/{:02}/data.osm", position + 1);
                    files.push((
                        name.clone(),
                        rosm_core::xml::write_string(data).into_bytes(),
                    ));
                    layer_files.push(Some(name));
                }
                None => layer_files.push(None),
            }
        }
        let session_xml = write_jos(session, &layer_files);
        files.insert(0, ("session.jos".to_string(), session_xml.into_bytes()));
        std::fs::write(path, crate::zip::write_entries(&files))
    } else {
        let layer_files = vec![None; session.layers.len()];
        std::fs::write(path, write_jos(session, &layer_files))
    }
}

/// Serializes the session document in JOSM's format (attributes alphabetically sorted,
/// four-space indentation, as the Java XML transformer writes it).
pub fn write_jos(session: &Session, layer_files: &[Option<String>]) -> String {
    let mut out = String::from("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n");
    out.push_str("<josm-session version=\"0.1\">\n");
    if let Some(viewport) = &session.viewport {
        out.push_str("    <viewport>\n");
        out.push_str(&format!(
            "        <center lat=\"{}\" lon=\"{}\"/>\n",
            crate::proj::java_double_to_string(viewport.center_lat),
            crate::proj::java_double_to_string(viewport.center_lon)
        ));
        out.push_str(&format!(
            "        <scale meter-per-pixel=\"{}\"/>\n",
            crate::proj::java_double_to_string(viewport.meter_per_pixel)
        ));
        out.push_str("    </viewport>\n");
    }
    if let Some(projection) = &session.projection {
        out.push_str("    <projection>\n");
        out.push_str("        <projection-choice>\n");
        out.push_str(&format!(
            "            <id>{}</id>\n",
            escape_text(&projection.id)
        ));
        if projection.parameters.is_empty() {
            out.push_str("            <parameters/>\n");
        } else {
            out.push_str("            <parameters>\n");
            for parameter in &projection.parameters {
                out.push_str(&format!(
                    "                <param>{}</param>\n",
                    escape_text(parameter)
                ));
            }
            out.push_str("            </parameters>\n");
        }
        out.push_str("        </projection-choice>\n");
        if let Some(code) = &projection.code {
            out.push_str(&format!("        <code>{}</code>\n", escape_text(code)));
        }
        out.push_str("    </projection>\n");
    }
    if session.layers.is_empty() {
        out.push_str("    <layers/>\n");
    } else {
        out.push_str("    <layers");
        if let Some(active) = session.active {
            out.push_str(&format!(" active=\"{}\"", active + 1));
        }
        out.push_str(">\n");
        for (position, layer) in session.layers.iter().enumerate() {
            let file = layer_files
                .get(position)
                .cloned()
                .flatten()
                .unwrap_or_else(|| layer.file.clone());
            out.push_str(&format!(
                "        <layer index=\"{}\" name=\"{}\" type=\"{}\" version=\"{}\" visible=\"{}\">\n",
                layer.index,
                escape_attr(&layer.name),
                escape_attr(&layer.layer_type),
                escape_attr(&layer.version),
                layer.visible
            ));
            out.push_str(&format!(
                "            <file>{}</file>\n",
                escape_text(&file)
            ));
            out.push_str("        </layer>\n");
        }
        out.push_str("    </layers>\n");
    }
    out.push_str("</josm-session>\n");
    out
}

fn escape_text(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn escape_attr(text: &str) -> String {
    escape_text(text)
        .replace('"', "&quot;")
        .replace('\n', "&#10;")
        .replace('\r', "&#13;")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sessions_dir() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/sessions")
    }

    #[test]
    fn reads_an_empty_session() {
        for name in ["empty.jos", "empty.joz"] {
            let session = read_file(&sessions_dir().join(name)).unwrap();
            assert!(session.layers.is_empty(), "{name}");
            assert_eq!(
                session.viewport,
                Some(Viewport {
                    center_lat: 0.0,
                    center_lon: 0.0,
                    meter_per_pixel: 10.0
                })
            );
        }
    }

    #[test]
    fn reads_osm_layers_from_jos_and_joz() {
        for name in ["osm.jos", "osm.joz"] {
            let session = read_file(&sessions_dir().join(name)).unwrap();
            assert_eq!(session.layers.len(), 1, "{name}");
            let layer = &session.layers[0];
            assert_eq!(layer.name, "OSM layer name");
            assert_eq!(layer.layer_type, "osm-data");
            assert_eq!(layer.version, "0.1");
            assert!(layer.visible);
            let data = layer.data.as_ref().expect("loaded OSM data");
            // The recorded data.osm next to the session is an empty OSM file.
            assert!(data.nodes.is_empty());
            assert!(data.ways.is_empty());
        }
    }

    #[test]
    fn reads_a_session_without_supported_layers() {
        // Ticket #17701: an imagery layer is not imported headlessly.
        let xml = r#"<?xml version="1.0" encoding="utf-8"?>
<josm-session version="0.1">
    <layers active="1">
        <layer index="1" name="GPS" type="imagery" version="0.1" visible="true">
            <id>osm-gps</id>
            <type>tms</type>
            <url>https://example.org/{zoom}/{x}/{y}.png</url>
        </layer>
    </layers>
</josm-session>"#;
        let session = read_jos(xml, &|_| Err(invalid("no file"))).unwrap();
        assert!(session.layers.is_empty());
        assert_eq!(session.active, Some(0));
    }

    #[test]
    fn writes_the_recorded_jos_layout() {
        let session = Session {
            viewport: Some(Viewport {
                center_lat: 0.0,
                center_lon: 0.0,
                meter_per_pixel: 10.0,
            }),
            layers: vec![SessionLayer {
                index: 1,
                name: "OSM layer name".to_string(),
                visible: true,
                opacity: 1.0,
                layer_type: "osm-data".to_string(),
                version: "0.1".to_string(),
                file: "data.osm".to_string(),
                data: None,
            }],
            ..Session::default()
        };
        // The recorded osm.jos fixture (CRLF, hand-written "10") reads the same shape;
        // this is the current writer's output: Java's Double.toString and LF endings.
        let expected = concat!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n",
            "<josm-session version=\"0.1\">\n",
            "    <viewport>\n",
            "        <center lat=\"0.0\" lon=\"0.0\"/>\n",
            "        <scale meter-per-pixel=\"10.0\"/>\n",
            "    </viewport>\n",
            "    <layers>\n",
            "        <layer index=\"1\" name=\"OSM layer name\" type=\"osm-data\" version=\"0.1\" visible=\"true\">\n",
            "            <file>data.osm</file>\n",
            "        </layer>\n",
            "    </layers>\n",
            "</josm-session>\n",
        );
        assert_eq!(write_jos(&session, &[None]), expected);
    }

    #[test]
    fn round_trips_osm_data_through_jos_and_joz() {
        let data = rosm_core::xml::parse_str(
            r#"<osm version='0.6'><node id='1' lat='1.5' lon='2.5'><tag k='name' v='A node'/></node>
               <way id='2'><nd ref='1'/><nd ref='1'/><tag k='highway' v='path'/></way></osm>"#,
        );
        let directory =
            std::env::temp_dir().join(format!("rosm-session-test-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let osm_path = directory.join("data.osm");
        rosm_core::xml::write_file(&osm_path, &data).unwrap();

        let session = Session {
            viewport: Some(Viewport {
                center_lat: 1.5,
                center_lon: 2.5,
                meter_per_pixel: 3.0,
            }),
            active: Some(0),
            layers: vec![SessionLayer {
                index: 1,
                name: "round trip".to_string(),
                visible: false,
                opacity: 0.5,
                layer_type: "osm-data".to_string(),
                version: "0.1".to_string(),
                file: "data.osm".to_string(),
                data: Some(data),
            }],
            ..Session::default()
        };

        let jos_path = directory.join("session.jos");
        write_file(&session, &jos_path).unwrap();
        let read_back = read_file(&jos_path).unwrap();
        assert_eq!(read_back.layers.len(), 1);
        assert_eq!(read_back.layers[0].name, "round trip");
        assert!(!read_back.layers[0].visible);
        assert_eq!(read_back.active, Some(0));
        let read_data = read_back.layers[0].data.as_ref().unwrap();
        assert_eq!(read_data.nodes.len(), 1);
        assert_eq!(read_data.ways.len(), 1);
        assert_eq!(read_data.node(1).unwrap().tags.get("name"), Some("A node"));

        let joz_path = directory.join("session.joz");
        write_file(&session, &joz_path).unwrap();
        let read_back = read_file(&joz_path).unwrap();
        assert_eq!(read_back.layers.len(), 1);
        assert_eq!(read_back.layers[0].data.as_ref().unwrap().nodes.len(), 1);
        std::fs::remove_dir_all(&directory).ok();
    }
}
