//! Editor sessions: the open file, the viewport and the layer setup saved to
//! a small text file and restored later.
//!
//! The format is one `key value` per line so it stays readable and diffable:
//!
//! ```text
//! rosm-session 1
//! file /data/berlin.osm
//! center 52.52 13.405
//! zoom 1200
//! theme system
//! nodes true
//! ways true
//! gpx /data/track.gpx
//! imagery https://tile.openstreetmap.org/{z}/{x}/{y}.png
//! ```

use std::path::Path;

use crate::app::RosmApp;
use crate::layers::Layer;
use crate::ui::ThemeMode;

/// The saved state of one editor window.
#[derive(Clone, Debug, PartialEq)]
pub struct Session {
    /// The OSM file that was open.
    pub file: Option<String>,
    pub center_lat: f64,
    pub center_lon: f64,
    pub zoom: f64,
    pub theme: ThemeMode,
    pub show_nodes: bool,
    pub show_ways: bool,
    /// GPX layer files, in layer order.
    pub gpx: Vec<String>,
    /// Imagery tile URL templates, in layer order.
    pub imagery: Vec<String>,
}

impl Default for Session {
    fn default() -> Self {
        Self {
            file: None,
            center_lat: 0.0,
            center_lon: 0.0,
            zoom: 200.0,
            theme: ThemeMode::System,
            show_nodes: true,
            show_ways: true,
            gpx: Vec::new(),
            imagery: Vec::new(),
        }
    }
}

impl Session {
    /// Captures the current state of the app.
    pub fn from_app(app: &RosmApp) -> Self {
        let mut session = Self {
            file: app.source.as_ref().map(|path| path.display().to_string()),
            center_lat: app.map.center_lat,
            center_lon: app.map.center_lon,
            zoom: app.map.zoom,
            theme: app.shell.theme,
            show_nodes: app.map.show_nodes,
            show_ways: app.map.show_ways,
            gpx: Vec::new(),
            imagery: Vec::new(),
        };
        for layer in &app.layers.items {
            match layer {
                Layer::Gpx(gpx) => {
                    if let Some(path) = &gpx.path {
                        session.gpx.push(path.display().to_string());
                    }
                }
                Layer::Imagery(imagery) => session.imagery.push(imagery.url_template.clone()),
            }
        }
        session
    }

    pub fn to_text(&self) -> String {
        let mut out = String::from("rosm-session 1\n");
        if let Some(file) = &self.file {
            out.push_str(&format!("file {file}\n"));
        }
        out.push_str(&format!("center {} {}\n", self.center_lat, self.center_lon));
        out.push_str(&format!("zoom {}\n", self.zoom));
        out.push_str(&format!("theme {}\n", self.theme.key()));
        out.push_str(&format!("nodes {}\n", self.show_nodes));
        out.push_str(&format!("ways {}\n", self.show_ways));
        for gpx in &self.gpx {
            out.push_str(&format!("gpx {gpx}\n"));
        }
        for imagery in &self.imagery {
            out.push_str(&format!("imagery {imagery}\n"));
        }
        out
    }

    /// Parses a session file; unknown keys are ignored so old files keep
    /// loading after the format grows.
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut session = Self::default();
        let mut header = false;
        for (number, line) in text.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let (key, rest) = line
                .split_once(char::is_whitespace)
                .map(|(key, rest)| (key, rest.trim()))
                .unwrap_or((line, ""));
            match key {
                "rosm-session" => {
                    if rest != "1" {
                        return Err(format!("Unsupported session version {rest:?}"));
                    }
                    header = true;
                }
                "file" if !rest.is_empty() => session.file = Some(rest.to_owned()),
                "center" => {
                    let mut parts = rest.split_whitespace();
                    let lat = parts
                        .next()
                        .and_then(|v| v.parse().ok())
                        .ok_or_else(|| format!("line {}: bad center latitude", number + 1))?;
                    let lon = parts
                        .next()
                        .and_then(|v| v.parse().ok())
                        .ok_or_else(|| format!("line {}: bad center longitude", number + 1))?;
                    session.center_lat = lat;
                    session.center_lon = lon;
                }
                "zoom" => {
                    session.zoom = rest
                        .parse()
                        .map_err(|_| format!("line {}: bad zoom", number + 1))?;
                }
                "theme" => session.theme = ThemeMode::from_key(rest),
                "nodes" => session.show_nodes = rest != "false",
                "ways" => session.show_ways = rest != "false",
                "gpx" if !rest.is_empty() => session.gpx.push(rest.to_owned()),
                "imagery" if !rest.is_empty() => session.imagery.push(rest.to_owned()),
                _ => {}
            }
        }
        if !header {
            return Err("Not a ROSM session file (missing the rosm-session header)".to_owned());
        }
        Ok(session)
    }
}

/// The session dialog state.
#[derive(Default)]
pub struct SessionState {
    pub dialog: bool,
    pub path_input: String,
    pub error: Option<String>,
}

impl RosmApp {
    /// Writes the session to `path`.
    pub fn save_session(&mut self, path: &Path) -> Result<(), String> {
        let text = Session::from_app(self).to_text();
        std::fs::write(path, text)
            .map_err(|error| format!("Could not save {}: {error}", path.display()))?;
        self.shell
            .set_status(format!("Saved session {}", path.display()));
        Ok(())
    }

    /// Reads a session, reopens its OSM file and restores the view and the
    /// layers. GPX/imagery entries that cannot be restored are reported but do
    /// not abort the load.
    pub fn load_session(&mut self, path: &Path) -> Result<(), String> {
        let text = std::fs::read_to_string(path)
            .map_err(|error| format!("Could not read {}: {error}", path.display()))?;
        let session = Session::parse(&text)?;
        if let Some(file) = &session.file {
            self.open_path(Path::new(file))
                .map_err(|error| format!("Could not open {file}: {error}"))?;
        }
        self.map.center_lat = session.center_lat;
        self.map.center_lon = session.center_lon;
        self.map.zoom = session
            .zoom
            .clamp(crate::map::MapView::MIN_ZOOM, crate::map::MapView::MAX_ZOOM);
        self.map.show_nodes = session.show_nodes;
        self.map.show_ways = session.show_ways;
        self.shell.theme = session.theme;
        self.layers.items.clear();
        let mut problems = Vec::new();
        for gpx in &session.gpx {
            if let Err(error) = self.layers.import_gpx(Path::new(gpx)) {
                problems.push(error);
            }
        }
        for imagery in &session.imagery {
            self.layers.add_imagery(imagery);
        }
        self.shell
            .set_status(format!("Loaded session {}", path.display()));
        if problems.is_empty() {
            Ok(())
        } else {
            Err(problems.join("; "))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Scripted/test imagery never touches the network.
    struct EmptyFetcher;

    impl crate::layers::TileFetcher for EmptyFetcher {
        fn fetch(&self, _url: &str) -> Result<Vec<u8>, String> {
            Err("no tiles in tests".to_owned())
        }
    }

    fn fixture() -> RosmApp {
        RosmApp::new(rosm_core::xml::parse_str(
            "<osm version='0.6'><node id='1' lat='52.9' lon='8.4'/></osm>",
        ))
    }

    #[test]
    fn session_text_round_trips() {
        let session = Session {
            file: Some("/data/test.osm".to_owned()),
            center_lat: 52.5,
            center_lon: 8.5,
            zoom: 1234.5,
            theme: ThemeMode::Light,
            show_nodes: false,
            show_ways: true,
            gpx: vec!["/data/track.gpx".to_owned()],
            imagery: vec!["https://tiles.test/{z}/{x}/{y}.png".to_owned()],
        };
        let parsed = Session::parse(&session.to_text()).unwrap();
        assert_eq!(parsed, session);
    }

    #[test]
    fn a_session_theme_system_round_trips() {
        let text = "rosm-session 1\ntheme system\n";
        let session = Session::parse(text).unwrap();
        assert_eq!(session.theme, ThemeMode::System);
        assert!(session.to_text().contains("theme system"));
    }

    #[test]
    fn a_session_needs_the_header() {
        let error = Session::parse("zoom 4\n").unwrap_err();
        assert!(error.contains("rosm-session"));
        let error = Session::parse("rosm-session 9\n").unwrap_err();
        assert!(error.contains("version"));
    }

    #[test]
    fn saving_and_loading_restores_the_view_and_layers() {
        let mut app = fixture();
        app.map.center_lat = 52.6;
        app.map.center_lon = 8.6;
        app.map.zoom = 900.0;
        app.map.show_nodes = false;
        app.shell.theme = ThemeMode::Light;
        app.layers.add_imagery_with(
            "https://tiles.test/{z}/{x}/{y}.png",
            std::rc::Rc::new(EmptyFetcher),
        );
        let path = std::env::temp_dir().join("rosm-gui-session-test.rosmsession");
        app.save_session(&path).unwrap();

        let mut loaded = fixture();
        loaded.map.zoom = 1.0;
        loaded.load_session(&path).unwrap();
        assert_eq!(loaded.map.center_lat, 52.6);
        assert_eq!(loaded.map.center_lon, 8.6);
        assert_eq!(loaded.map.zoom, 900.0);
        assert!(!loaded.map.show_nodes);
        assert_eq!(loaded.shell.theme, ThemeMode::Light);
        assert_eq!(loaded.layers.items.len(), 1);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn a_session_with_a_missing_gpx_still_loads_the_view() {
        let mut app = fixture();
        app.map.zoom = 500.0;
        let path = std::env::temp_dir().join("rosm-gui-session-missing.rosmsession");
        std::fs::write(
            &path,
            "rosm-session 1\nzoom 700\ngpx /definitely/not/here.gpx\n",
        )
        .unwrap();
        let error = app.load_session(&path).unwrap_err();
        assert!(error.contains("Could not read"));
        assert_eq!(app.map.zoom, 700.0);
        let _ = std::fs::remove_file(path);
    }
}
