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
    /// GPX layer names, parallel to `gpx`.
    pub gpx_names: Vec<String>,
    /// GPX layer transparencies, parallel to `gpx`.
    pub gpx_opacities: Vec<f32>,
    /// Imagery tile URL templates, in layer order.
    pub imagery: Vec<String>,
    /// Imagery layer names, parallel to `imagery`.
    pub imagery_names: Vec<String>,
    /// Imagery layer transparencies, parallel to `imagery`.
    pub imagery_opacities: Vec<f32>,
    /// Imagery provider ids (catalogue ids or name slugs), parallel to
    /// `imagery`; they key the offset bookmarks.
    pub imagery_providers: Vec<String>,
    /// Alignment offsets (east/north metres) of the imagery layers, in the
    /// same order as `imagery`. Shorter than `imagery` in older sessions.
    pub imagery_offsets: Vec<(f64, f64)>,
    /// OSM data layer source files, in layer order. Empty in sessions written
    /// before automatic session restore existed.
    pub data_layers: Vec<String>,
    /// OSM data layer names, parallel to `data_layers`.
    pub data_layer_names: Vec<String>,
    /// OSM data layer transparencies, parallel to `data_layers`.
    pub data_layer_opacities: Vec<f32>,
    /// Downloaded areas of each data layer, parallel to `data_layers`: one
    /// `(min_lat, min_lon, max_lat, max_lon)` tuple per downloaded rectangle.
    pub data_layer_extents: Vec<Vec<(f64, f64, f64, f64)>>,
    /// Index of the active data layer.
    pub active_layer: usize,
    /// The dock's layer stack, top row first, as `data:N`/`extra:N`/`notes`
    /// keys. Empty in sessions written before the stack was saved.
    pub dock_order: Vec<String>,
    /// Audio-layer recording files, in import order.
    pub audio: Vec<String>,
    /// Sync offsets (seconds) of the audio recordings, parallel to `audio`.
    /// Shorter than `audio` in older sessions.
    pub audio_offsets: Vec<f64>,
    /// Transparency of the notes overlay.
    pub notes_opacity: f32,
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
            gpx_names: Vec::new(),
            gpx_opacities: Vec::new(),
            imagery: Vec::new(),
            imagery_names: Vec::new(),
            imagery_opacities: Vec::new(),
            imagery_providers: Vec::new(),
            imagery_offsets: Vec::new(),
            data_layers: Vec::new(),
            data_layer_names: Vec::new(),
            data_layer_opacities: Vec::new(),
            data_layer_extents: Vec::new(),
            active_layer: 0,
            dock_order: Vec::new(),
            audio: Vec::new(),
            audio_offsets: Vec::new(),
            notes_opacity: 1.0,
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
            gpx_names: Vec::new(),
            gpx_opacities: Vec::new(),
            imagery: Vec::new(),
            imagery_names: Vec::new(),
            imagery_opacities: Vec::new(),
            imagery_providers: Vec::new(),
            imagery_offsets: Vec::new(),
            data_layers: Vec::new(),
            data_layer_names: Vec::new(),
            data_layer_opacities: Vec::new(),
            data_layer_extents: Vec::new(),
            active_layer: 0,
            dock_order: Vec::new(),
            audio: Vec::new(),
            audio_offsets: Vec::new(),
            notes_opacity: 1.0,
        };
        // Where each live layer lands in the saved per-kind lists, so the dock
        // stack can be written as stable keys even when a layer has no source
        // and is not restored.
        let mut data_saved = vec![None; app.data_layers.items.len()];
        let mut gpx_saved = vec![None; app.layers.items.len()];
        let mut imagery_saved = vec![None; app.layers.items.len()];
        for entry in &app.media.entries {
            if entry.kind == crate::media::MediaKind::Audio {
                session.audio.push(entry.path.display().to_string());
                session.audio_offsets.push(entry.sync_offset);
            }
        }
        for (index, layer) in app.data_layers.items.iter().enumerate() {
            // The active layer's source lives in `app.source`, the inactive
            // ones keep theirs in the layer slot.
            let source = if index == app.data_layers.active {
                app.source.clone()
            } else {
                layer.source.clone()
            };
            if let Some(path) = source {
                if index == app.data_layers.active {
                    session.active_layer = session.data_layers.len();
                }
                data_saved[index] = Some(session.data_layers.len());
                session.data_layers.push(path.display().to_string());
                session.data_layer_names.push(layer.name.clone());
                session.data_layer_opacities.push(layer.opacity);
                session.data_layer_extents.push(layer.extent.to_pairs());
            }
        }
        if session.data_layers.is_empty() {
            session.active_layer = 0;
        }
        for (index, layer) in app.layers.items.iter().enumerate() {
            match layer {
                Layer::Gpx(gpx) => {
                    if let Some(path) = &gpx.path {
                        gpx_saved[index] = Some(session.gpx.len());
                        session.gpx.push(path.display().to_string());
                        session.gpx_names.push(gpx.name.clone());
                        session.gpx_opacities.push(gpx.opacity);
                    }
                }
                Layer::Imagery(imagery) => {
                    imagery_saved[index] = Some(session.imagery.len());
                    session.imagery.push(imagery.url_template());
                    session.imagery_names.push(imagery.name.clone());
                    session.imagery_opacities.push(imagery.opacity);
                    session.imagery_providers.push(imagery.provider_id.clone());
                    session
                        .imagery_offsets
                        .push((imagery.offset.east, imagery.offset.north));
                }
            }
        }
        session.dock_order = crate::layer_dock::rows(app)
            .into_iter()
            .filter_map(|row| match row.layer {
                crate::layer_dock::LayerRef::Data(index) => {
                    data_saved.get(index).copied().flatten().map(|n| format!("data:{n}"))
                }
                crate::layer_dock::LayerRef::Extra(index) => gpx_saved
                    .get(index)
                    .copied()
                    .flatten()
                    .map(|n| format!("gpx:{n}"))
                    .or_else(|| {
                        imagery_saved
                            .get(index)
                            .copied()
                            .flatten()
                            .map(|n| format!("imagery:{n}"))
                    }),
                crate::layer_dock::LayerRef::Notes => Some("notes".to_owned()),
            })
            .collect();
        session.notes_opacity = app.services.notes.opacity;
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
        for (index, gpx) in self.gpx.iter().enumerate() {
            out.push_str(&format!("gpx {gpx}\n"));
            if let Some(name) = self.gpx_names.get(index) {
                out.push_str(&format!("gpx-name {name}\n"));
            }
            if let Some(opacity) = self.gpx_opacities.get(index) {
                out.push_str(&format!("gpx-opacity {opacity}\n"));
            }
        }
        for (index, imagery) in self.imagery.iter().enumerate() {
            out.push_str(&format!("imagery {imagery}\n"));
            if let Some((east, north)) = self.imagery_offsets.get(index) {
                out.push_str(&format!("imagery-offset {east} {north}\n"));
            }
            if let Some(opacity) = self.imagery_opacities.get(index) {
                out.push_str(&format!("imagery-opacity {opacity}\n"));
            }
            if let Some(provider) = self.imagery_providers.get(index) {
                out.push_str(&format!("imagery-provider {provider}\n"));
            }
            if let Some(name) = self.imagery_names.get(index) {
                out.push_str(&format!("imagery-name {name}\n"));
            }
        }
        for (index, layer) in self.data_layers.iter().enumerate() {
            out.push_str(&format!("layer {layer}\n"));
            if let Some(name) = self.data_layer_names.get(index) {
                out.push_str(&format!("layer-name {name}\n"));
            }
            if let Some(opacity) = self.data_layer_opacities.get(index) {
                out.push_str(&format!("layer-opacity {opacity}\n"));
            }
            match self.data_layer_extents.get(index) {
                Some(areas) if !areas.is_empty() => {
                    for (min_lat, min_lon, max_lat, max_lon) in areas {
                        out.push_str(&format!(
                            "extent {min_lat} {min_lon} {max_lat} {max_lon}\n"
                        ));
                    }
                }
                Some(_) => out.push_str("extent none\n"),
                None => {}
            }
        }
        if self.active_layer != 0 {
            out.push_str(&format!("active {}\n", self.active_layer));
        }
        for key in &self.dock_order {
            out.push_str(&format!("dock-order {key}\n"));
        }
        for (index, audio) in self.audio.iter().enumerate() {
            out.push_str(&format!("audio {audio}\n"));
            if let Some(offset) = self.audio_offsets.get(index) {
                out.push_str(&format!("audio-offset {offset}\n"));
            }
        }
        if self.notes_opacity != 1.0 {
            out.push_str(&format!("notes-opacity {}\n", self.notes_opacity));
        }
        out
    }

    /// Whether there is anything worth restoring.
    pub fn has_content(&self) -> bool {
        self.file.is_some()
            || !self.data_layers.is_empty()
            || !self.gpx.is_empty()
            || !self.imagery.is_empty()
            || !self.audio.is_empty()
    }

    /// The data layer names shown in the restore prompt; falls back to the
    /// legacy single `file` entry for sessions written before layers existed.
    pub fn layers_for_display(&self) -> Vec<String> {
        if self.data_layers.is_empty() {
            self.file.iter().cloned().collect()
        } else {
            self.data_layers.clone()
        }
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
                "gpx-name" => session.gpx_names.push(rest.to_owned()),
                "gpx-opacity" => session.gpx_opacities.push(parse_opacity(rest)),
                "imagery" if !rest.is_empty() => session.imagery.push(rest.to_owned()),
                "imagery-name" => session.imagery_names.push(rest.to_owned()),
                "imagery-opacity" => session.imagery_opacities.push(parse_opacity(rest)),
                "imagery-provider" => session.imagery_providers.push(rest.to_owned()),
                "notes-opacity" => session.notes_opacity = parse_opacity(rest),
                "imagery-offset" => match rest.split_once(char::is_whitespace) {
                    Some((east, north)) => match (east.parse::<f64>(), north.trim().parse::<f64>()) {
                        (Ok(east), Ok(north)) if east.is_finite() && north.is_finite() => {
                            session.imagery_offsets.push((east, north));
                        }
                        _ => session.imagery_offsets.push((0.0, 0.0)),
                    },
                    None => session.imagery_offsets.push((0.0, 0.0)),
                },
                "layer" if !rest.is_empty() => {
                    session.data_layers.push(rest.to_owned());
                    // One extent list per layer; `extent` lines that follow
                    // append to it.
                    session.data_layer_extents.push(Vec::new());
                }
                "layer-name" => session.data_layer_names.push(rest.to_owned()),
                "layer-opacity" => session.data_layer_opacities.push(parse_opacity(rest)),
                "extent" => {
                    let Some(areas) = session.data_layer_extents.last_mut() else {
                        continue;
                    };
                    if rest == "none" {
                        areas.clear();
                        continue;
                    }
                    let mut parts = rest.split_whitespace().filter_map(|part| part.parse().ok());
                    if let (Some(min_lat), Some(min_lon), Some(max_lat), Some(max_lon)) =
                        (parts.next(), parts.next(), parts.next(), parts.next())
                        && [min_lat, min_lon, max_lat, max_lon]
                            .iter()
                            .all(|value| f64::is_finite(*value))
                    {
                        areas.push((min_lat, min_lon, max_lat, max_lon));
                    }
                }
                "active" => session.active_layer = rest.parse().unwrap_or(0),
                "dock-order" if !rest.is_empty() => session.dock_order.push(rest.to_owned()),
                "audio" if !rest.is_empty() => session.audio.push(rest.to_owned()),
                "audio-offset" => session
                    .audio_offsets
                    .push(rest.parse().ok().filter(|value: &f64| value.is_finite()).unwrap_or(0.0)),
                _ => {}
            }
        }
        if !header {
            return Err("Not a ROSM session file (missing the rosm-session header)".to_owned());
        }
        Ok(session)
    }
}

/// Parses a saved layer opacity, clamped to `0..=1`; a malformed or
/// non-finite value falls back to fully opaque.
fn parse_opacity(text: &str) -> f32 {
    text.trim()
        .parse::<f32>()
        .ok()
        .filter(|value| value.is_finite())
        .map(|value| value.clamp(0.0, 1.0))
        .unwrap_or(1.0)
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
        crate::settings::write_private_atomic(path, &text)?;
        self.shell.set_status(self.shell.tf("Saved session {0}", &[&path.display()]));
        Ok(())
    }

    /// Reads a session, reopens its OSM data layers and restores the view and
    /// the overlays. GPX/imagery entries that cannot be restored are reported
    /// but do not abort the load.
    pub fn load_session(&mut self, path: &Path) -> Result<(), String> {
        let text = std::fs::read_to_string(path)
            .map_err(|error| format!("Could not read {}: {error}", path.display()))?;
        let session = Session::parse(&text)?;
        let mut problems = Vec::new();
        if session.data_layers.is_empty() {
            // Sessions written before automatic restore carry only `file`.
            if let Some(file) = &session.file {
                self.open_path(Path::new(file))
                    .map_err(|error| format!("Could not open {file}: {error}"))?;
            }
        } else {
            self.data_layers.reset();
            self.editor = rosm_core::Editor::from_data(crate::osm::DataSet::default());
            self.source = None;
            self.dirty = false;
            self.shell.selection.clear();
            let mut opened = 0;
            for file in &session.data_layers {
                match self.open_data_layer(Path::new(file)) {
                    Ok(_) => opened += 1,
                    Err(error) => problems.push(format!("Could not open {file}: {error}")),
                }
            }
            if opened > 0 {
                // Drop the empty placeholder left by `reset`.
                self.remove_data_layer(0);
                let active = session.active_layer.min(self.data_layers.len() - 1);
                if active != self.data_layers.active {
                    self.switch_data_layer(active);
                }
            }
            // The stored extents only line up when every layer opened.
            if opened == session.data_layers.len() {
                for (index, areas) in session.data_layer_extents.iter().enumerate() {
                    if let Some(layer) = self.data_layers.items.get_mut(index) {
                        layer.extent = crate::data_layers::DownloadExtent::from_pairs(areas);
                    }
                }
                // Renamed layers keep their name across a save/restore.
                for (index, name) in session.data_layer_names.iter().enumerate() {
                    if let Some(layer) = self.data_layers.items.get_mut(index) {
                        layer.name = name.clone();
                    }
                }
                for (index, opacity) in session.data_layer_opacities.iter().enumerate() {
                    if let Some(layer) = self.data_layers.items.get_mut(index) {
                        layer.opacity = opacity.clamp(0.0, 1.0);
                    }
                }
            }
        }
        if session.center_lat.is_finite()
            && session.center_lon.is_finite()
            && (-90.0..=90.0).contains(&session.center_lat)
            && (-180.0..=180.0).contains(&session.center_lon)
        {
            self.map.center_lat = session.center_lat;
            self.map.center_lon = session.center_lon;
        }
        if session.zoom.is_finite() {
            self.map.zoom = session
                .zoom
                .clamp(crate::map::MapView::MIN_ZOOM, crate::map::MapView::MAX_ZOOM);
        }
        self.map.show_nodes = session.show_nodes;
        self.map.show_ways = session.show_ways;
        self.shell.theme = session.theme;
        self.layers.items.clear();
        for gpx in &session.gpx {
            if let Err(error) = self.layers.import_gpx(Path::new(gpx)) {
                problems.push(error);
            }
        }
        for (index, name) in session.gpx_names.iter().enumerate() {
            if let Some(Layer::Gpx(layer)) = self.layers.items.get_mut(index) {
                layer.name = name.clone();
            }
        }
        for (index, opacity) in session.gpx_opacities.iter().enumerate() {
            if let Some(Layer::Gpx(layer)) = self.layers.items.get_mut(index) {
                layer.opacity = opacity.clamp(0.0, 1.0);
            }
        }
        for (index, imagery) in session.imagery.iter().enumerate() {
            match self.layers.add_imagery(imagery) {
                Ok(layer_index) => {
                    if let Some((east, north)) = session.imagery_offsets.get(index)
                        && let Some(Layer::Imagery(layer)) =
                            self.layers.items.get_mut(layer_index)
                    {
                        layer.set_offset(*east, *north);
                    }
                    if let Some(opacity) = session.imagery_opacities.get(index)
                        && let Some(Layer::Imagery(layer)) =
                            self.layers.items.get_mut(layer_index)
                    {
                        layer.opacity = opacity.clamp(0.0, 1.0);
                    }
                    if let Some(provider) = session.imagery_providers.get(index)
                        && let Some(Layer::Imagery(layer)) =
                            self.layers.items.get_mut(layer_index)
                    {
                        layer.provider_id = provider.clone();
                    }
                    if let Some(name) = session.imagery_names.get(index)
                        && let Some(Layer::Imagery(layer)) =
                            self.layers.items.get_mut(layer_index)
                    {
                        layer.name = name.clone();
                    }
                }
                Err(error) => problems.push(error),
            }
        }
        // The audio layer is restored with each recording's sync offset, like
        // the imagery offsets above. A recording that no longer exists is
        // reported but does not abort the load.
        if !session.audio.is_empty() {
            self.media.playback.close();
            self.media.playing = None;
            self.media
                .entries
                .retain(|entry| entry.kind != crate::media::MediaKind::Audio);
            for (index, file) in session.audio.iter().enumerate() {
                match crate::media::entry_from_file(Path::new(file)) {
                    Ok(mut entry) => {
                        if let Some(offset) = session.audio_offsets.get(index) {
                            entry.sync_offset = *offset;
                        }
                        self.media.entries.push(entry);
                    }
                    Err(error) => problems.push(error),
                }
            }
            self.media.visible = true;
        }
        // Restore the dock stack. Keys name the saved per-kind lists, so the
        // order survives the gpx-before-imagery import order.
        self.services.notes.opacity = session.notes_opacity.clamp(0.0, 1.0);
        let gpx_indices: Vec<usize> = self
            .layers
            .items
            .iter()
            .enumerate()
            .filter_map(|(index, layer)| matches!(layer, Layer::Gpx(_)).then_some(index))
            .collect();
        let imagery_indices: Vec<usize> = self
            .layers
            .items
            .iter()
            .enumerate()
            .filter_map(|(index, layer)| matches!(layer, Layer::Imagery(_)).then_some(index))
            .collect();
        let mut restored_order = Vec::new();
        for key in &session.dock_order {
            let (kind, number) = match key.split_once(':') {
                Some((kind, number)) => (kind, number.parse::<usize>().ok()),
                None => (key.as_str(), None),
            };
            match kind {
                "data" => {
                    if let Some(index) = number
                        && index < self.data_layers.len()
                    {
                        restored_order.push(crate::layer_dock::LayerRef::Data(index));
                    }
                }
                "gpx" => {
                    if let Some(index) = number.and_then(|number| gpx_indices.get(number))
                    {
                        restored_order.push(crate::layer_dock::LayerRef::Extra(*index));
                    }
                }
                "imagery" => {
                    if let Some(index) = number.and_then(|number| imagery_indices.get(number))
                    {
                        restored_order.push(crate::layer_dock::LayerRef::Extra(*index));
                    }
                }
                "notes" if crate::layer_dock::notes_present(self) => {
                    restored_order.push(crate::layer_dock::LayerRef::Notes);
                }
                _ => {}
            }
        }
        self.layer_order = crate::layer_dock::LayerOrder::default();
        if restored_order.is_empty() {
            // An old session has no stack: keep the historic list order.
            let natural = crate::layer_dock::LayerOrder::natural(
                self.data_layers.len(),
                self.layers.items.len(),
                crate::layer_dock::notes_present(self),
            );
            self.layer_order.set(natural);
        } else {
            self.layer_order.set(restored_order);
        }
        self.sync_layer_order();
        self.shell.set_status(self.shell.tf("Loaded session {0}", &[&path.display()]));
        if problems.is_empty() {
            Ok(())
        } else {
            Err(problems.join("; "))
        }
    }
}

/// `$ROSM_SESSION_FILE`, else `$XDG_CONFIG_HOME/rosm/session.rosmsession`,
/// else `$HOME/.config/rosm/session.rosmsession`.
pub fn default_session_path() -> Option<std::path::PathBuf> {
    if let Ok(path) = std::env::var("ROSM_SESSION_FILE")
        && !path.trim().is_empty()
    {
        return Some(std::path::PathBuf::from(path));
    }
    Some(
        crate::settings::config_dir()?
            .join("rosm")
            .join("session.rosmsession"),
    )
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
            gpx_names: vec!["Track".to_owned()],
            gpx_opacities: vec![0.75],
            imagery: vec!["https://tiles.test/{z}/{x}/{y}.png".to_owned()],
            imagery_names: vec!["Tiles".to_owned()],
            imagery_opacities: vec![0.5],
            imagery_providers: vec!["standard".to_owned()],
            imagery_offsets: vec![(12.5, -3.25)],
            data_layers: vec!["/data/one.osm".to_owned(), "/data/two.osm".to_owned()],
            data_layer_names: vec!["One".to_owned(), "Two".to_owned()],
            data_layer_opacities: vec![1.0, 0.25],
            data_layer_extents: vec![
                Vec::new(),
                vec![
                    (51.0, 7.0, 52.0, 8.0),
                    (51.5, 8.5, 52.5, 9.5),
                ],
            ],
            active_layer: 1,
            dock_order: vec![
                "extra:0".to_owned(),
                "data:1".to_owned(),
                "data:0".to_owned(),
            ],
            audio: vec!["/data/rec_20261207_143000.wav".to_owned()],
            audio_offsets: vec![1.5],
            notes_opacity: 0.5,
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
    fn a_session_restores_every_data_layer_and_the_active_one() {
        let base = std::env::temp_dir();
        let first = base.join(format!("rosm-gui-session-layer-{}-a.osm", std::process::id()));
        let second = base.join(format!("rosm-gui-session-layer-{}-b.osm", std::process::id()));
        std::fs::write(
            &first,
            "<osm version='0.6'><node id='7' lat='1' lon='2'/></osm>",
        )
        .unwrap();
        std::fs::write(
            &second,
            "<osm version='0.6'><node id='8' lat='3' lon='4'/></osm>",
        )
        .unwrap();
        let mut app = fixture();
        app.open_data_layer(&first).unwrap();
        app.open_data_layer(&second).unwrap();
        let active = app.data_layers.active;
        app.data_layers.items[active].extent.add(rosm_core::model::Bounds {
            min_lat: 3.0,
            min_lon: 4.0,
            max_lat: 3.5,
            max_lon: 4.5,
        });
        app.data_layers.items[active].extent.add(rosm_core::model::Bounds {
            min_lat: 3.2,
            min_lon: 4.2,
            max_lat: 3.7,
            max_lon: 4.7,
        });
        let path = base.join(format!("rosm-gui-session-layers-{}.rosmsession", std::process::id()));
        app.save_session(&path).unwrap();

        let mut loaded = fixture();
        loaded.load_session(&path).unwrap();
        assert_eq!(loaded.data_layer_count(), 2);
        assert_eq!(loaded.data_layers.active, 1);
        assert_eq!(loaded.active_layer_name(), second.file_name().unwrap().to_str().unwrap());
        assert!(loaded.data().node(8).is_some());
        assert_eq!(loaded.data_layers.items[0].source.as_deref(), Some(first.as_path()));
        assert_eq!(
            loaded.data_layers.items[1].extent.to_pairs(),
            vec![(3.0, 4.0, 3.5, 4.5), (3.2, 4.2, 3.7, 4.7)]
        );
        let _ = std::fs::remove_file(first);
        let _ = std::fs::remove_file(second);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn the_dock_order_round_trips_through_a_session() {
        let base = std::env::temp_dir();
        let mut files = Vec::new();
        let mut app = fixture();
        app.remove_data_layer(0);
        for name in ["dock-a", "dock-b", "dock-c"] {
            let path = base.join(format!("rosm-gui-{name}-{}.osm", std::process::id()));
            std::fs::write(
                &path,
                "<osm version='0.6'><node id='7' lat='1' lon='2'/></osm>",
            )
            .unwrap();
            app.open_data_layer(&path).unwrap();
            files.push(path);
        }
        app.layers
            .add_imagery_with(
                "https://tiles.test/{z}/{x}/{y}.png",
                std::rc::Rc::new(EmptyFetcher),
            )
            .unwrap();
        app.sync_layer_order();
        let before = crate::layer_dock::order(&app);
        assert_eq!(before.len(), 4);
        // The imagery added with the low-level method resolves on top; take it
        // to the third place.
        let imagery = *before
            .iter()
            .find(|layer| matches!(layer, crate::layer_dock::LayerRef::Extra(_)))
            .unwrap();
        assert_eq!(imagery, before[0]);
        assert!(crate::layer_dock::move_layer(&mut app, imagery, 2));
        let expected = crate::layer_dock::order(&app);
        assert_ne!(expected, before);
        let active = app.data_layers.active;

        let path = base.join(format!("rosm-gui-dock-order-{}.rosmsession", std::process::id()));
        app.save_session(&path).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("dock-order imagery:0"), "{text}");

        let mut loaded = fixture();
        loaded.load_session(&path).unwrap();
        assert_eq!(crate::layer_dock::order(&loaded), expected);
        assert_eq!(loaded.data_layers.active, active);
        for file in files {
            let _ = std::fs::remove_file(file);
        }
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn saving_and_loading_restores_the_view_and_layers() {
        let mut app = fixture();
        app.map.center_lat = 52.6;
        app.map.center_lon = 8.6;
        app.map.zoom = 900.0;
        app.map.show_nodes = false;
        app.shell.theme = ThemeMode::Light;
        app.layers
            .add_imagery_with(
                "https://tiles.test/{z}/{x}/{y}.png",
                std::rc::Rc::new(EmptyFetcher),
            )
            .unwrap();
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
    fn every_imagery_kind_round_trips_through_a_session() {
        use crate::imagery::{ImagerySource, WmsSource};
        let mut app = fixture();
        app.layers
            .add_imagery_with(
                "https://tiles.test/{z}/{x}/{y}.png",
                std::rc::Rc::new(EmptyFetcher),
            )
            .unwrap();
        app.layers
            .add_imagery_with(
                "https://template.test/?BBOX={bbox}&WIDTH={width}&HEIGHT={height}",
                std::rc::Rc::new(EmptyFetcher),
            )
            .unwrap();
        let mut wms = WmsSource::new("https://wms.test/geoserver/wms");
        wms.layers = "ortho:photo".to_owned();
        wms.styles = "bright".to_owned();
        wms.format = "image/jpeg".to_owned();
        wms.version = "1.3.0".to_owned();
        wms.crs = "EPSG:4326".to_owned();
        wms.transparent = false;
        app.layers.add_imagery_source(
            "wms",
            ImagerySource::Wms(wms.clone()),
            std::rc::Rc::new(EmptyFetcher),
        );
        let path = std::env::temp_dir().join(format!(
            "rosm-gui-session-imagery-kinds-{}.rosmsession",
            std::process::id()
        ));
        app.save_session(&path).unwrap();

        let mut loaded = fixture();
        loaded.load_session(&path).unwrap();
        let sources: Vec<ImagerySource> = loaded
            .layers
            .items
            .iter()
            .filter_map(|layer| match layer {
                Layer::Imagery(imagery) => Some(imagery.source.clone()),
                Layer::Gpx(_) => None,
            })
            .collect();
        assert_eq!(sources.len(), 3);
        assert!(matches!(sources[0], ImagerySource::Slippy { .. }));
        assert!(matches!(sources[1], ImagerySource::Template { .. }));
        assert_eq!(sources[2], ImagerySource::Wms(wms));
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn imagery_offsets_round_trip_through_the_session() {
        let mut app = fixture();
        app.layers
            .add_imagery_with(
                "https://tiles.test/{z}/{x}/{y}.png",
                std::rc::Rc::new(EmptyFetcher),
            )
            .unwrap();
        let imagery = app.layers.topmost_imagery_mut().unwrap();
        imagery.set_offset(8.5, -2.0);
        imagery.provider_id = "standard".to_owned();
        let path = std::env::temp_dir().join(format!(
            "rosm-gui-session-offset-{}.rosmsession",
            std::process::id()
        ));
        app.save_session(&path).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("imagery-offset 8.5 -2"), "{text}");
        assert!(text.contains("imagery-provider standard"), "{text}");

        let mut loaded = fixture();
        loaded.load_session(&path).unwrap();
        let imagery = loaded.layers.topmost_imagery_mut().unwrap();
        assert_eq!(imagery.offset, crate::layers::ImageryOffset { east: 8.5, north: -2.0 });
        assert_eq!(imagery.provider_id, "standard");
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn audio_recordings_and_their_sync_offsets_round_trip() {
        let wav = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/rec_20261207_143000.wav");
        let mut app = fixture();
        app.media
            .entries
            .push(crate::media::entry_from_file(&wav).unwrap());
        app.media.set_sync_offset(0, 2.5);
        let path = std::env::temp_dir().join(format!(
            "rosm-gui-session-audio-{}.rosmsession",
            std::process::id()
        ));
        app.save_session(&path).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("audio-offset 2.5"), "{text}");

        let mut loaded = fixture();
        loaded.load_session(&path).unwrap();
        assert_eq!(loaded.media.entries.len(), 1);
        assert_eq!(loaded.media.entries[0].kind, crate::media::MediaKind::Audio);
        assert_eq!(loaded.media.entries[0].sync_offset, 2.5);
        assert!(loaded.media.visible);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn layer_opacities_round_trip_through_the_session() {
        let base = std::env::temp_dir();
        let osm = base.join(format!("rosm-gui-opacity-{}.osm", std::process::id()));
        let gpx_path = base.join(format!("rosm-gui-opacity-{}.gpx", std::process::id()));
        std::fs::write(
            &osm,
            "<osm version='0.6'><node id='7' lat='1' lon='2'/></osm>",
        )
        .unwrap();
        std::fs::write(
            &gpx_path,
            "<gpx><trk><trkseg><trkpt lat='1' lon='2'/><trkpt lat='3' lon='4'/></trkseg></trk></gpx>",
        )
        .unwrap();
        let mut app = fixture();
        app.open_data_layer(&osm).unwrap();
        app.layers
            .add_imagery_with(
                "https://tiles.test/{z}/{x}/{y}.png",
                std::rc::Rc::new(EmptyFetcher),
            )
            .unwrap();
        app.layers.import_gpx(&gpx_path).unwrap();
        app.data_layers.items[app.data_layers.active].opacity = 0.5;
        app.layers.topmost_imagery_mut().unwrap().opacity = 0.25;
        let gpx = app
            .layers
            .items
            .iter_mut()
            .find_map(|layer| match layer {
                Layer::Gpx(gpx) => Some(gpx),
                _ => None,
            })
            .unwrap();
        gpx.opacity = 0.75;
        app.services.notes.opacity = 0.4;

        let path = base.join(format!("rosm-gui-opacity-{}.rosmsession", std::process::id()));
        app.save_session(&path).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("layer-opacity 0.5"), "{text}");
        assert!(text.contains("imagery-opacity 0.25"), "{text}");
        assert!(text.contains("gpx-opacity 0.75"), "{text}");
        assert!(text.contains("notes-opacity 0.4"), "{text}");

        let mut loaded = fixture();
        loaded.load_session(&path).unwrap();
        assert_eq!(loaded.data_layers.items[0].opacity, 0.5);
        assert_eq!(loaded.layers.items[0].opacity(), 0.75, "GPX is imported first");
        assert_eq!(loaded.layers.items[1].opacity(), 0.25, "then imagery");
        assert_eq!(loaded.services.notes.opacity, 0.4);
        let _ = std::fs::remove_file(osm);
        let _ = std::fs::remove_file(gpx_path);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn an_old_session_without_opacities_loads_them_as_full() {
        let mut app = fixture();
        let path = std::env::temp_dir().join(format!(
            "rosm-gui-session-old-opacity-{}.rosmsession",
            std::process::id()
        ));
        std::fs::write(
            &path,
            "rosm-session 1\nimagery https://tiles.test/{z}/{x}/{y}.png\n",
        )
        .unwrap();
        app.load_session(&path).unwrap();
        assert_eq!(app.layers.topmost_imagery_mut().unwrap().opacity, 1.0);
        assert_eq!(app.services.notes.opacity, 1.0);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn an_old_session_without_offsets_loads_them_as_zero() {
        let mut app = fixture();
        let path = std::env::temp_dir().join(format!(
            "rosm-gui-session-old-offset-{}.rosmsession",
            std::process::id()
        ));
        std::fs::write(
            &path,
            "rosm-session 1\nimagery https://tiles.test/{z}/{x}/{y}.png\n",
        )
        .unwrap();
        app.load_session(&path).unwrap();
        let offset = app.layers.topmost_imagery_mut().unwrap().offset;
        assert_eq!(offset, crate::layers::ImageryOffset::default());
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

    #[test]
    fn sessions_are_written_atomically_under_a_lock() {
        let path = std::env::temp_dir().join(format!(
            "rosm-gui-session-atomic-{}.rosmsession",
            std::process::id()
        ));
        let mut app = fixture();
        app.map.zoom = 500.0;
        app.save_session(&path).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(Session::parse(&text).unwrap().zoom, 500.0);

        // Four writers race on one file; the lock plus the rename means a
        // reader only ever sees one complete session.
        let handles: Vec<_> = (0..4)
            .map(|writer| {
                let path = path.clone();
                std::thread::spawn(move || {
                    for round in 0..10 {
                        let text = format!("rosm-session 1\nzoom {}\n", writer * 100 + round);
                        crate::settings::write_private_atomic(&path, &text).unwrap();
                    }
                })
            })
            .collect();
        for handle in handles {
            handle.join().unwrap();
        }
        let text = std::fs::read_to_string(&path).unwrap();
        Session::parse(&text).expect("the session file is never torn");

        // No temporary file is left behind (the lock file is intentional).
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let leftovers: Vec<String> = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .filter_map(|entry| {
                let entry = entry.unwrap();
                let file = entry.file_name().to_string_lossy().into_owned();
                file.starts_with(&format!(".{name}.tmp-")).then_some(file)
            })
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn a_saved_dock_order_with_unknown_missing_and_repeated_keys_is_repaired() {
        let path = std::env::temp_dir().join(format!(
            "rosm-gui-session-dock-hostile-{}.rosmsession",
            std::process::id()
        ));
        std::fs::write(
            &path,
            "rosm-session 1\n\
             zoom 700\n\
             dock-order data:0\n\
             dock-order data:0\n\
             dock-order data:7\n\
             dock-order bogus:3\n\
             dock-order notes\n\
             dock-order not-a-key\n",
        )
        .unwrap();
        let mut app = fixture();
        app.load_session(&path).unwrap();
        // One data layer, no extra layers and no notes: the stack is exactly
        // one valid row, and no unknown key created a phantom layer.
        assert_eq!(
            crate::layer_dock::order(&app),
            vec![crate::layer_dock::LayerRef::Data(0)]
        );
        assert_eq!(crate::layer_dock::rows(&app).len(), 1);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn a_session_with_extreme_view_numbers_is_clamped_or_ignored() {
        let path = std::env::temp_dir().join(format!(
            "rosm-gui-session-extreme-{}.rosmsession",
            std::process::id()
        ));
        std::fs::write(
            &path,
            "rosm-session 1\ncenter NaN inf\nzoom inf\ntheme no-such-theme\n\
             audio-offset NaN\nimagery-offset 1e999 -1e999\n",
        )
        .unwrap();
        let mut app = fixture();
        let (lat, lon) = (app.map.center_lat, app.map.center_lon);
        app.load_session(&path).unwrap();
        assert_eq!((app.map.center_lat, app.map.center_lon), (lat, lon));
        assert!(app.map.zoom.is_finite());
        assert!(
            (crate::map::MapView::MIN_ZOOM..=crate::map::MapView::MAX_ZOOM)
                .contains(&app.map.zoom)
        );
        assert!(app.media.entries.is_empty(), "a NaN audio offset is ignored");
        let _ = std::fs::remove_file(path);
    }
}
