//! Extra map layers on top of the OSM data: imagery tiles and GPX tracks.
//!
//! The OSM document is the editor layer; these are view-only layers listed in
//! the Layers dock, each one switchable and removable. Imagery is fetched as
//! standard `{z}/{x}/{y}` tiles through a [`TileFetcher`] (the real one uses
//! `ureq`, tests supply a fake), decoded with the `image` crate into egui
//! textures and drawn under the OSM data. GPX layers are parsed by
//! `rosm_core::gpx` and drawn over the data.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use egui::{Color32, Painter, Pos2, Rect, TextureHandle, TextureOptions};

use crate::app::RosmApp;
use crate::map::{MapView, project, unproject};

/// Fetches one tile's bytes (PNG/JPEG...). The real one does HTTP; tests
/// return a canned image.
pub trait TileFetcher {
    fn fetch(&self, url: &str) -> Result<Vec<u8>, String>;
}

/// Downloads tiles with the OSM API client's HTTP stack.
pub struct HttpTileFetcher;

impl TileFetcher for HttpTileFetcher {
    fn fetch(&self, url: &str) -> Result<Vec<u8>, String> {
        rosm_core::api::http_get_bytes(url)
    }
}

/// One imagery background: a tile URL template and its texture cache.
pub struct ImageryLayer {
    pub name: String,
    /// `{z}`, `{x}` and `{y}` placeholders, e.g.
    /// `https://tile.openstreetmap.org/{z}/{x}/{y}.png`.
    pub url_template: String,
    pub visible: bool,
    pub opacity: f32,
    fetcher: Rc<dyn TileFetcher>,
    /// Fetched tiles; `None` remembers a failed tile so it is not retried.
    tiles: HashMap<(u32, u32, u32), Option<TextureHandle>>,
}

impl ImageryLayer {
    pub fn new(
        name: impl Into<String>,
        url_template: impl Into<String>,
        fetcher: Rc<dyn TileFetcher>,
    ) -> Self {
        Self {
            name: name.into(),
            url_template: url_template.into(),
            visible: true,
            opacity: 1.0,
            fetcher,
            tiles: HashMap::new(),
        }
    }

    /// The URL of one tile.
    pub fn tile_url(&self, z: u32, x: u32, y: u32) -> String {
        self.url_template
            .replace("{z}", &z.to_string())
            .replace("{x}", &x.to_string())
            .replace("{y}", &y.to_string())
    }

    /// How many tiles have been fetched (successfully or not), for tests.
    pub fn cached_tiles(&self) -> usize {
        self.tiles.len()
    }

    /// Draws the visible tiles, fetching at most `max_fetches` new ones.
    fn paint(
        &mut self,
        ctx: &egui::Context,
        painter: &Painter,
        rect: Rect,
        map: &MapView,
        max_fetches: usize,
    ) {
        if !self.visible {
            return;
        }
        let z = tile_zoom(map.zoom);
        let n = 2u32.pow(z);
        let (min_lat, min_lon) = map.lat_lon_at(rect, Pos2::new(rect.min.x, rect.max.y));
        let (max_lat, max_lon) = map.lat_lon_at(rect, Pos2::new(rect.max.x, rect.min.y));
        let (left, top) = tile_coords(max_lat, min_lon, z);
        let (right, bottom) = tile_coords(min_lat, max_lon, z);
        let x0 = left.floor().max(0.0) as u32;
        let y0 = top.floor().max(0.0) as u32;
        let x1 = (right.floor() as u32).min(n.saturating_sub(1));
        let y1 = (bottom.floor() as u32).min(n.saturating_sub(1));
        if x0 > x1 || y0 > y1 {
            return;
        }

        let fetcher = self.fetcher.clone();
        let mut fetches = 0;
        for y in y0..=y1 {
            for x in x0..=x1 {
                let key = (z, x, y);
                if !self.tiles.contains_key(&key) {
                    if fetches >= max_fetches {
                        continue;
                    }
                    fetches += 1;
                    let texture = fetcher
                        .fetch(&self.tile_url(z, x, y))
                        .ok()
                        .and_then(|bytes| texture_from_bytes(ctx, &bytes, key));
                    self.tiles.insert(key, texture);
                }
                let Some(Some(texture)) = self.tiles.get(&key) else {
                    continue;
                };
                let (min_lat, min_lon, max_lat, max_lon) = tile_bounds(x, y, z);
                let corner_a = map.screen_pos(rect, max_lat, min_lon);
                let corner_b = map.screen_pos(rect, min_lat, max_lon);
                let tile_rect = Rect::from_two_pos(corner_a, corner_b);
                if !tile_rect.intersects(rect) {
                    continue;
                }
                let tint = Color32::from_white_alpha((self.opacity.clamp(0.0, 1.0) * 255.0) as u8);
                painter.image(
                    texture.id(),
                    tile_rect,
                    Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(1.0, 1.0)),
                    tint,
                );
            }
        }
    }
}

fn texture_from_bytes(
    ctx: &egui::Context,
    bytes: &[u8],
    key: (u32, u32, u32),
) -> Option<TextureHandle> {
    let image = image::load_from_memory(bytes).ok()?.to_rgba8();
    let size = [image.width() as usize, image.height() as usize];
    let pixels = egui::ColorImage::from_rgba_unmultiplied(size, image.as_raw());
    let (z, x, y) = key;
    Some(ctx.load_texture(format!("tile-{z}-{x}-{y}"), pixels, TextureOptions::LINEAR))
}

/// A GPX layer: tracks, routes and waypoints from one file.
pub struct GpxLayer {
    pub name: String,
    pub path: Option<PathBuf>,
    pub gpx: rosm_core::gpx::Gpx,
    pub visible: bool,
}

impl GpxLayer {
    pub fn from_file(path: &Path) -> Result<Self, String> {
        let gpx = rosm_core::gpx::read_file(path)
            .map_err(|error| format!("Could not read {}: {error}", path.display()))?;
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("GPX")
            .to_owned();
        Ok(Self {
            name,
            path: Some(path.to_path_buf()),
            gpx,
            visible: true,
        })
    }
}

/// One entry of the extra layer list.
pub enum Layer {
    Imagery(ImageryLayer),
    Gpx(GpxLayer),
}

impl Layer {
    pub fn name(&self) -> &str {
        match self {
            Self::Imagery(layer) => &layer.name,
            Self::Gpx(layer) => &layer.name,
        }
    }

    pub fn kind_label(&self) -> &'static str {
        match self {
            Self::Imagery(_) => "imagery",
            Self::Gpx(_) => "GPX",
        }
    }

    pub fn visible(&self) -> bool {
        match self {
            Self::Imagery(layer) => layer.visible,
            Self::Gpx(layer) => layer.visible,
        }
    }

    /// The tooltip detail: the tile template or the GPX file path.
    pub fn detail(&self) -> String {
        match self {
            Self::Imagery(layer) => layer.url_template.clone(),
            Self::Gpx(layer) => layer
                .path
                .as_ref()
                .map(|path| path.display().to_string())
                .unwrap_or_else(|| "GPX".to_owned()),
        }
    }

    pub fn set_visible(&mut self, visible: bool) {
        match self {
            Self::Imagery(layer) => layer.visible = visible,
            Self::Gpx(layer) => layer.visible = visible,
        }
    }
}

/// The extra layers plus the add-layer dialogs.
#[derive(Default)]
pub struct Layers {
    pub items: Vec<Layer>,
    pub gpx_dialog: bool,
    pub gpx_path: String,
    pub imagery_dialog: bool,
    pub imagery_url: String,
    pub error: Option<String>,
}

impl Layers {
    /// Adds an imagery layer using the real HTTP fetcher.
    pub fn add_imagery(&mut self, url: &str) -> usize {
        self.add_imagery_with(url, Rc::new(HttpTileFetcher))
    }

    /// Adds an imagery layer with an injected fetcher (tests).
    pub fn add_imagery_with(&mut self, url: &str, fetcher: Rc<dyn TileFetcher>) -> usize {
        let name = imagery_name(url);
        self.items
            .push(Layer::Imagery(ImageryLayer::new(name, url, fetcher)));
        self.items.len() - 1
    }

    /// Imports a GPX file as a new layer.
    pub fn import_gpx(&mut self, path: &Path) -> Result<usize, String> {
        let layer = GpxLayer::from_file(path)?;
        self.items.push(Layer::Gpx(layer));
        Ok(self.items.len() - 1)
    }

    pub fn remove(&mut self, index: usize) {
        if index < self.items.len() {
            self.items.remove(index);
        }
    }

    /// Draws the imagery backgrounds (under the OSM data).
    pub fn paint_background(
        &mut self,
        ctx: &egui::Context,
        painter: &Painter,
        rect: Rect,
        map: &MapView,
    ) {
        for layer in &mut self.items {
            if let Layer::Imagery(imagery) = layer {
                imagery.paint(ctx, painter, rect, map, 4);
            }
        }
    }

    /// Draws the GPX layers (over the OSM data).
    pub fn paint_foreground(&self, painter: &Painter, rect: Rect, map: &MapView) {
        for layer in &self.items {
            if let Layer::Gpx(gpx) = layer
                && gpx.visible
            {
                map.paint_gpx(painter, rect, &gpx.gpx);
            }
        }
    }
}

impl RosmApp {
    /// Adds the imagery URL typed in the dialog.
    pub fn add_imagery_layer(&mut self) {
        let url = self.layers.imagery_url.trim().to_owned();
        if url.is_empty() {
            self.layers.error = Some("Enter a tile URL template".to_owned());
            return;
        }
        if !url.contains("{z}") || !url.contains("{x}") || !url.contains("{y}") {
            self.layers.error =
                Some("The URL needs {z}, {x} and {y} placeholders".to_owned());
            return;
        }
        self.layers.add_imagery(&url);
        self.layers.imagery_dialog = false;
        self.layers.error = None;
        self.shell
            .set_status(format!("Added imagery layer {}", imagery_name(&url)));
    }

    /// Imports the GPX path typed in the dialog.
    pub fn import_gpx_layer(&mut self) {
        let path = PathBuf::from(self.layers.gpx_path.trim());
        if path.as_os_str().is_empty() {
            self.layers.error = Some("Enter a GPX file path".to_owned());
            return;
        }
        match self.layers.import_gpx(&path) {
            Ok(_) => {
                self.layers.gpx_dialog = false;
                self.layers.error = None;
                self.shell
                    .set_status(format!("Imported {}", path.display()));
            }
            Err(error) => self.layers.error = Some(error),
        }
    }
}

/// A readable layer name from a tile URL: its host, or the template itself.
fn imagery_name(url: &str) -> String {
    url.split("://")
        .nth(1)
        .unwrap_or(url)
        .split('/')
        .next()
        .filter(|host| !host.is_empty())
        .unwrap_or("Imagery")
        .to_owned()
}

/// The tile zoom level whose tiles are about 256 px at this map zoom.
pub fn tile_zoom(map_zoom: f64) -> u32 {
    let zoom = (360.0 * map_zoom / 256.0).log2();
    zoom.clamp(0.0, 19.0).round() as u32
}

/// Fractional tile coordinates (x, y) of a position at zoom `z`.
pub fn tile_coords(lat: f64, lon: f64, z: u32) -> (f64, f64) {
    let n = 2f64.powi(z as i32);
    let x = (lon + 180.0) / 360.0 * n;
    let (_, mercator_y) = project(lat, lon);
    let y = (180.0 - mercator_y) / 360.0 * n;
    (x, y)
}

/// The geographic bounds of one tile: (min_lat, min_lon, max_lat, max_lon).
pub fn tile_bounds(x: u32, y: u32, z: u32) -> (f64, f64, f64, f64) {
    let n = 2f64.powi(z as i32);
    let min_lon = x as f64 / n * 360.0 - 180.0;
    let max_lon = (x + 1) as f64 / n * 360.0 - 180.0;
    let north = unproject(0.0, 180.0 - y as f64 / n * 360.0).0;
    let south = unproject(0.0, 180.0 - (y + 1) as f64 / n * 360.0).0;
    (south, min_lon, north, max_lon)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    struct FakeFetcher {
        calls: RefCell<Vec<String>>,
        bytes: Vec<u8>,
    }

    impl TileFetcher for FakeFetcher {
        fn fetch(&self, url: &str) -> Result<Vec<u8>, String> {
            self.calls.borrow_mut().push(url.to_owned());
            Ok(self.bytes.clone())
        }
    }

    /// A 2x2 red PNG.
    fn png() -> Vec<u8> {
        let image = image::RgbaImage::from_pixel(2, 2, image::Rgba([200, 40, 40, 255]));
        let mut bytes = Vec::new();
        image
            .write_to(
                &mut std::io::Cursor::new(&mut bytes),
                image::ImageFormat::Png,
            )
            .unwrap();
        bytes
    }

    fn fake() -> Rc<FakeFetcher> {
        Rc::new(FakeFetcher {
            calls: RefCell::new(Vec::new()),
            bytes: png(),
        })
    }

    #[test]
    fn tile_zoom_scales_with_the_map_zoom() {
        assert_eq!(tile_zoom(256.0), 8);
        assert_eq!(tile_zoom(1e-9), 0);
        assert_eq!(tile_zoom(1e12), 19);
    }

    #[test]
    fn tile_coordinates_match_the_projection() {
        let (x, y) = tile_coords(0.0, 0.0, 0);
        assert!((x - 0.5).abs() < 1e-9);
        assert!((y - 0.5).abs() < 1e-9);
        // One tile at z=1 covers the north-west quarter; the equator is the
        // middle of the world.
        let (x, y) = tile_coords(0.0, -90.0, 1);
        assert!((x - 0.5).abs() < 1e-9);
        // The equator is the boundary between the two rows at z=1.
        assert!((y - 1.0).abs() < 1e-9);
        // A northern latitude sits above the equator (a smaller tile y).
        let (_, equator) = tile_coords(0.0, 0.0, 1);
        let (_, north) = tile_coords(45.0, 0.0, 1);
        assert!(north < equator);
    }

    #[test]
    fn tile_bounds_round_trip() {
        let (min_lat, min_lon, max_lat, max_lon) = tile_bounds(1, 1, 2);
        assert!(min_lat < max_lat && min_lon < max_lon);
        assert!(min_lat <= 0.0 && max_lat >= 0.0);
        assert!(min_lon <= 0.0 && max_lon >= 0.0);
    }

    #[test]
    fn tile_url_expands_the_placeholders() {
        let layer = ImageryLayer::new(
            "test",
            "https://tiles.test/{z}/{x}/{y}.png",
            fake(),
        );
        assert_eq!(layer.tile_url(3, 4, 5), "https://tiles.test/3/4/5.png");
    }

    #[test]
    fn imagery_fetches_each_tile_once() {
        let ctx = egui::Context::default();
        let fetcher = fake();
        let mut layer = ImageryLayer::new("test", "https://tiles.test/{z}/{x}/{y}.png", fetcher.clone());
        let map = MapView::default();
        let rect = Rect::from_min_size(Pos2::ZERO, egui::vec2(640.0, 480.0));
        let mut output = ctx.run_ui(Default::default(), |ui| {
            let painter = ui.painter();
            layer.paint(ui.ctx(), painter, rect, &map, 8);
            let cached = layer.cached_tiles();
            assert!(cached > 0);
            layer.paint(ui.ctx(), painter, rect, &map, 8);
            assert_eq!(layer.cached_tiles(), cached, "no tile is fetched twice");
        });
        output.textures_delta.clear();
        assert_eq!(fetcher.calls.borrow().len(), layer.cached_tiles());
    }

    #[test]
    fn importing_a_gpx_file_makes_a_removable_layer() {
        let path = std::env::temp_dir().join("rosm-gui-layer-test.gpx");
        std::fs::write(
            &path,
            "<gpx><trk><trkseg><trkpt lat='1' lon='2'/><trkpt lat='3' lon='4'/></trkseg></trk></gpx>",
        )
        .unwrap();
        let mut layers = Layers::default();
        let index = layers.import_gpx(&path).unwrap();
        assert_eq!(layers.items[index].kind_label(), "GPX");
        assert!(layers.items[index].visible());
        layers.items[index].set_visible(false);
        assert!(!layers.items[index].visible());
        layers.remove(index);
        assert!(layers.items.is_empty());
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn a_missing_gpx_file_is_an_error() {
        let mut layers = Layers::default();
        let error = layers
            .import_gpx(Path::new("/definitely/not/here.gpx"))
            .unwrap_err();
        assert!(error.contains("Could not read"));
    }

    #[test]
    fn the_imagery_dialog_validates_the_template() {
        let mut app = RosmApp::new(crate::osm::DataSet::default());
        app.layers.imagery_url = "https://tiles.test/plain.png".to_owned();
        app.add_imagery_layer();
        assert!(
            app.layers
                .error
                .as_deref()
                .unwrap()
                .contains("{z}")
        );
        app.layers.imagery_url = "https://tiles.test/{z}/{x}/{y}.png".to_owned();
        app.add_imagery_layer();
        assert_eq!(app.layers.items.len(), 1);
        assert_eq!(app.layers.items[0].name(), "tiles.test");
    }
}
