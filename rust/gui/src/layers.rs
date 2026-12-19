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
use std::sync::Arc;

use egui::{Color32, Painter, Pos2, Rect, TextureHandle, TextureOptions};

use crate::app::RosmApp;
use crate::imagery::ImagerySource;
use crate::map::{MapView, project};

pub use crate::imagery::tile_bounds;

/// Fetches one tile's bytes (PNG/JPEG...). The real one does HTTP; tests
/// return a canned image.
pub trait TileFetcher {
    fn fetch(&self, url: &str) -> Result<Vec<u8>, String>;

    /// Fetches one numbered tile. A caching fetcher keys its files by the
    /// coordinates; the plain HTTP fetcher ignores them.
    fn fetch_tile(&self, url: &str, _z: u32, _x: u32, _y: u32) -> Result<Vec<u8>, String> {
        self.fetch(url)
    }
}

/// The largest tile body accepted from a tile server. A 256x256 image is a
/// few hundred KiB at most; the bound stops a wrong URL from reading a huge
/// file into memory. `ureq` follows the server's redirects (up to five), so a
/// moved tile or WMS endpoint still works.
pub const MAX_TILE_BYTES: usize = 32 * 1024 * 1024;

/// Downloads tiles with the OSM API client's HTTP stack.
pub struct HttpTileFetcher;

impl TileFetcher for HttpTileFetcher {
    fn fetch(&self, url: &str) -> Result<Vec<u8>, String> {
        let bytes = rosm_core::api::http_get_bytes_limited(url, MAX_TILE_BYTES)?;
        // A 200 with no body is not a tile; report it instead of handing the
        // decoder empty bytes (which used to read as an empty layer).
        if bytes.is_empty() {
            return Err(format!("the tile server returned an empty body for {url}"));
        }
        Ok(bytes)
    }
}

/// The colour adjustments of an imagery layer. Opacity is separate because it
/// is applied as a paint tint instead of baking it into the texture.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ImageryAdjustment {
    /// Added to every channel, `-1.0..=1.0` (0 is unchanged).
    pub brightness: f32,
    /// Scales the distance from mid grey, `0.0..=2.0` (1 is unchanged).
    pub contrast: f32,
    /// The exponent applied to every channel, `0.1..=3.0` (1 is unchanged).
    pub gamma: f32,
}

impl Default for ImageryAdjustment {
    fn default() -> Self {
        Self {
            brightness: 0.0,
            contrast: 1.0,
            gamma: 1.0,
        }
    }
}

impl ImageryAdjustment {
    pub fn is_identity(self) -> bool {
        self.brightness == 0.0 && self.contrast == 1.0 && self.gamma == 1.0
    }

    /// Adjusts one 0-255 channel: brightness, then contrast around 128, then
    /// gamma as in JOSM's `GammaImageProcessor` (`255 * (v/255)^gamma`).
    pub fn channel(self, value: u8) -> u8 {
        let mut v = f32::from(value) / 255.0;
        v += self.brightness;
        v = (v - 0.5) * self.contrast + 0.5;
        v = v.clamp(0.0, 1.0);
        if self.gamma != 1.0 {
            v = v.powf(self.gamma);
        }
        (v.clamp(0.0, 1.0) * 255.0).round() as u8
    }

    /// Adjusts an RGBA buffer in place, leaving alpha untouched.
    pub fn adjust_rgba(self, rgba: &mut [u8]) {
        if self.is_identity() {
            return;
        }
        for pixel in rgba.chunks_exact_mut(4) {
            pixel[0] = self.channel(pixel[0]);
            pixel[1] = self.channel(pixel[1]);
            pixel[2] = self.channel(pixel[2]);
        }
    }
}

/// An imagery layer's alignment offset: metres east and north on the ground.
///
/// The offset is kept in metres rather than screen pixels so it means the same
/// thing at every zoom and survives a projection change; the viewport converts
/// it to its projected plane when the tiles are placed.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ImageryOffset {
    /// Metres to the east (negative is west).
    pub east: f64,
    /// Metres to the north (negative is south).
    pub north: f64,
}

impl ImageryOffset {
    #[cfg(test)]
    pub fn is_zero(self) -> bool {
        self.east == 0.0 && self.north == 0.0
    }

    /// The `east north` form written to the session file.
    pub fn to_setting(self) -> String {
        format!("{} {}", self.east, self.north)
    }

    /// Reads the `east north` form; non-finite values are rejected.
    pub fn from_setting(text: &str) -> Option<Self> {
        let mut parts = text.split_whitespace();
        let east: f64 = parts.next()?.parse().ok()?;
        let north: f64 = parts.next()?.parse().ok()?;
        if !east.is_finite() || !north.is_finite() {
            return None;
        }
        Some(Self { east, north })
    }
}

/// One imagery layer's offset drag mode: the layer being moved and the offset
/// to restore when the mode is cancelled with Esc.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ImageryAdjust {
    /// Index in [`Layers::items`].
    pub layer: usize,
    /// The layer's offset when the mode started.
    pub start: ImageryOffset,
}

/// One fetched tile: its original pixels so a slider change can re-render the
/// texture without another HTTP request.
struct ImageryTile {
    rgba: Vec<u8>,
    size: [usize; 2],
    texture: TextureHandle,
    adjustment: ImageryAdjustment,
}

/// One imagery background: a tile source and its texture cache.
pub struct ImageryLayer {
    pub name: String,
    /// The catalogue id (or a name-derived slug) of the provider this layer
    /// came from; offset bookmarks are keyed by it.
    pub provider_id: String,
    /// The slippy, WMS or generic template this layer fetches.
    pub source: ImagerySource,
    /// Hosts used for the `{s}` subdomain placeholder; the tile coordinates
    /// pick one deterministically so a tile keeps its host on every retry.
    pub subdomains: Vec<String>,
    pub visible: bool,
    pub opacity: f32,
    /// Brightness/contrast/gamma applied to every tile.
    pub adjustment: ImageryAdjustment,
    /// Alignment offset applied to every tile's placement (never to the tile
    /// cache key, so a pure offset change reuses the fetched textures).
    pub offset: ImageryOffset,
    /// The provider's attribution line, shown by the tile-info overlay.
    pub attribution: String,
    /// The last fetch or decode problem, shown in the Layers dock so a tile
    /// failure is not silently blank.
    pub last_error: Option<String>,
    /// Maximum cached tiles before the oldest entries are dropped.
    pub max_tiles: usize,
    /// Insertion order of the cached tiles, oldest first.
    tile_order: std::collections::VecDeque<(u32, u32, u32)>,
    fetcher: Rc<dyn TileFetcher>,
    /// Fetched tiles; `None` remembers a failed tile so it is not retried.
    tiles: HashMap<(u32, u32, u32), Option<ImageryTile>>,
}

/// The subdomains used when an imagery template contains `{s}` and does not
/// name its own list (the usual `a`/`b`/`c` tile hosts).
pub const DEFAULT_SUBDOMAINS: &[&str] = &["a", "b", "c"];

impl ImageryLayer {
    /// A layer from a URL string. An unparseable URL is kept as a generic
    /// template so old callers still get a layer; the add paths validate first.
    pub fn new(
        name: impl Into<String>,
        url_template: impl Into<String>,
        fetcher: Rc<dyn TileFetcher>,
    ) -> Self {
        let url_template = url_template.into();
        let source = ImagerySource::from_url(&url_template)
            .unwrap_or(ImagerySource::Template { template: url_template });
        Self::with_source(name, source, fetcher)
    }

    /// A layer from an already parsed source.
    pub fn with_source(
        name: impl Into<String>,
        source: ImagerySource,
        fetcher: Rc<dyn TileFetcher>,
    ) -> Self {
        let name = name.into();
        Self {
            provider_id: provider_slug(&name),
            name,
            source,
            subdomains: DEFAULT_SUBDOMAINS
                .iter()
                .map(|subdomain| (*subdomain).to_owned())
                .collect(),
            visible: true,
            opacity: 1.0,
            adjustment: ImageryAdjustment::default(),
            offset: ImageryOffset::default(),
            attribution: String::new(),
            last_error: None,
            max_tiles: 1024,
            tile_order: std::collections::VecDeque::new(),
            fetcher,
            tiles: HashMap::new(),
        }
    }

    /// The URL of one tile, built by the layer's source (slippy, WMS or a
    /// generic template). `{s}` picks one of [`Self::subdomains`].
    pub fn tile_url(&self, z: u32, x: u32, y: u32) -> String {
        self.source.tile_url(z, x, y, &self.subdomains)
    }

    /// The source URL as stored in a session or setting.
    pub fn url_template(&self) -> String {
        self.source.to_url()
    }

    /// A short source-kind label for the layer list.
    #[cfg(test)]
    pub fn kind_label(&self) -> &'static str {
        self.source.kind_label()
    }

    /// How many tiles have been fetched (successfully or not), for tests.
    pub fn cached_tiles(&self) -> usize {
        self.tiles.len()
    }

    /// The decoded pixel size of one cached tile, if it has been fetched.
    pub fn tile_size_of(&self, z: u32, x: u32, y: u32) -> Option<[usize; 2]> {
        match self.tiles.get(&(z, x, y)) {
            Some(Some(tile)) => Some(tile.size),
            _ => None,
        }
    }

    /// The adjustment baked into one cached tile, for tests.
    #[cfg(test)]
    pub fn tile_adjustment(&self, key: (u32, u32, u32)) -> Option<ImageryAdjustment> {
        match self.tiles.get(&key) {
            Some(Some(tile)) => Some(tile.adjustment),
            _ => None,
        }
    }

    /// Restores the default opacity and colour adjustment.
    pub fn reset_adjustment(&mut self) {
        self.opacity = 1.0;
        self.adjustment = ImageryAdjustment::default();
    }

    /// Sets the alignment offset in metres; non-finite values are ignored.
    pub fn set_offset(&mut self, east: f64, north: f64) {
        if east.is_finite() && north.is_finite() {
            self.offset = ImageryOffset { east, north };
        }
    }

    /// Moves the offset by a metre delta (the dock's nudge buttons).
    pub fn nudge_offset(&mut self, east: f64, north: f64) {
        self.set_offset(self.offset.east + east, self.offset.north + north);
    }

    /// Puts the imagery back exactly where the tile coordinates place it.
    pub fn reset_offset(&mut self) {
        self.offset = ImageryOffset::default();
    }

    /// The screen rectangle of one tile with the layer offset applied. The
    /// offset shifts the placement only, so the cached texture for `(z,x,y)`
    /// stays valid when it changes.
    pub fn tile_screen_rect(&self, rect: Rect, map: &MapView, z: u32, x: u32, y: u32) -> Rect {
        let (min_lat, min_lon, max_lat, max_lon) = tile_bounds(x, y, z);
        let corner_a = map.screen_pos(rect, max_lat, min_lon);
        let corner_b = map.screen_pos(rect, min_lat, max_lon);
        Rect::from_two_pos(corner_a, corner_b)
            .translate(map.imagery_offset_screen(self.offset.east, self.offset.north))
    }

    /// Draws the visible tiles, fetching at most `max_fetches` new ones.
    /// The download dialog reuses this for its overview map.
    pub(crate) fn paint(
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
        let Some(range) = crate::tile_info::visible_tile_range(map, rect, z) else {
            return;
        };

        let fetcher = self.fetcher.clone();
        let adjustment = self.adjustment;
        let opacity = self.opacity.clamp(0.0, 1.0);
        let mut fetches = 0;
        let mut pending = false;
        for y in range.y0..=range.y1 {
            for x in range.x0..=range.x1 {
                let key = (z, x, y);
                if !self.tiles.contains_key(&key) {
                    if fetches >= max_fetches {
                        pending = true;
                        continue;
                    }
                    fetches += 1;
                    let url = self.tile_url(z, x, y);
                    // A template (or an old setting) may name a local file or
                    // another scheme; only http(s) is ever fetched.
                    let tile = if !crate::imagery::is_http_url(&url) {
                        self.last_error = Some(format!(
                            "{url}: only http(s) imagery URLs are fetched"
                        ));
                        None
                    } else {
                        match fetcher.fetch_tile(&url, z, x, y) {
                        Ok(bytes) => match decode_tile(&bytes) {
                            Some((rgba, size)) => {
                                self.last_error = None;
                                let image = color_image(&rgba, size, adjustment);
                                Some(ImageryTile {
                                    rgba,
                                    size,
                                    texture: ctx.load_texture(
                                        format!("tile-{z}-{x}-{y}"),
                                        image,
                                        TextureOptions::LINEAR,
                                    ),
                                    adjustment,
                                })
                            }
                            None => {
                                self.last_error =
                                    Some(format!("{url}: the response is not a PNG/JPEG image"));
                                None
                            }
                        },
                        Err(error) => {
                            self.last_error = Some(format!("{url}: {error}"));
                            None
                        }
                        }
                    };
                    if self.tiles.len() >= self.max_tiles.max(1) {
                        while self.tiles.len() >= self.max_tiles.max(1) {
                            let Some(oldest) = self.tile_order.pop_front() else {
                                break;
                            };
                            self.tiles.remove(&oldest);
                        }
                    }
                    self.tiles.insert(key, tile);
                    self.tile_order.push_back(key);
                }
                // The rect depends only on the tile coordinates and the layer
                // offset, so compute it before borrowing the cached texture.
                let tile_rect = self.tile_screen_rect(rect, map, z, x, y);
                if !tile_rect.intersects(rect) {
                    continue;
                }
                let Some(Some(tile)) = self.tiles.get_mut(&key) else {
                    continue;
                };
                if tile.adjustment != adjustment {
                    tile.texture
                        .set(color_image(&tile.rgba, tile.size, adjustment), TextureOptions::LINEAR);
                    tile.adjustment = adjustment;
                }
                let tint = Color32::from_white_alpha((opacity * 255.0) as u8);
                painter.image(
                    tile.texture.id(),
                    tile_rect,
                    Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(1.0, 1.0)),
                    tint,
                );
            }
        }
        // Only a few tiles are fetched per frame so the UI stays responsive.
        // Ask for another frame while visible tiles are still missing.
        if pending {
            ctx.request_repaint();
        }
    }

    /// Forgets every cached tile (including failures) so the layer fetches
    /// again, e.g. after the connection came back.
    pub fn retry_tiles(&mut self) {
        self.tiles.clear();
        self.tile_order.clear();
        self.last_error = None;
    }

    /// Changes the cache bound, dropping the oldest tiles down to it.
    pub fn set_max_tiles(&mut self, max_tiles: usize) {
        self.max_tiles = max_tiles.max(1);
        while self.tiles.len() > self.max_tiles {
            let Some(oldest) = self.tile_order.pop_front() else {
                self.tiles.clear();
                break;
            };
            self.tiles.remove(&oldest);
        }
    }
}

/// The original RGBA pixels and their size of one fetched tile.
fn decode_tile(bytes: &[u8]) -> Option<(Vec<u8>, [usize; 2])> {
    let image = image::load_from_memory(bytes).ok()?.to_rgba8();
    Some((
        image.as_raw().clone(),
        [image.width() as usize, image.height() as usize],
    ))
}

/// A texture image from original pixels with the layer's adjustments applied.
fn color_image(rgba: &[u8], size: [usize; 2], adjustment: ImageryAdjustment) -> egui::ColorImage {
    let mut pixels = rgba.to_vec();
    adjustment.adjust_rgba(&mut pixels);
    egui::ColorImage::from_rgba_unmultiplied(size, &pixels)
}

/// A GPX layer: tracks, routes and waypoints from one file.
pub struct GpxLayer {
    pub name: String,
    pub path: Option<PathBuf>,
    pub gpx: rosm_core::gpx::Gpx,
    pub visible: bool,
    /// Layer transparency, `0.0..=1.0`; applied to every painted line.
    pub opacity: f32,
    /// How the lines are coloured (single colour or a gradient).
    pub color_mode: crate::gpx::GpxColorMode,
    /// The track shown in the profile and edited by the panel buttons.
    pub selected_track: usize,
    /// Whether the elevation profile window is open.
    pub profile_open: bool,
    /// The elevation profile of [`Self::selected_track`].
    pub profile: crate::gpx::ElevationProfile,
    /// The layer's own undo history (GPX edits never touch the OSM data undo).
    pub undo: Vec<rosm_core::gpx::Gpx>,
    pub redo: Vec<rosm_core::gpx::Gpx>,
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
        let mut layer = Self::from_gpx(name, gpx);
        layer.path = Some(path.to_path_buf());
        Ok(layer)
    }

    /// A layer from already parsed GPX, without a file path.
    pub fn from_gpx(name: impl Into<String>, gpx: rosm_core::gpx::Gpx) -> Self {
        let mut layer = Self {
            name: name.into(),
            path: None,
            gpx,
            visible: true,
            opacity: 1.0,
            color_mode: crate::gpx::GpxColorMode::default(),
            selected_track: 0,
            profile_open: false,
            profile: crate::gpx::ElevationProfile::default(),
            undo: Vec::new(),
            redo: Vec::new(),
        };
        layer.refresh_profile();
        layer
    }
}

/// Which GPX elements `MergeGpxLayerDialog` converts to OSM data.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GpxMergeOptions {
    pub tracks: bool,
    pub routes: bool,
    pub waypoints: bool,
}

impl Default for GpxMergeOptions {
    fn default() -> Self {
        Self {
            tracks: true,
            routes: true,
            waypoints: true,
        }
    }
}

/// Counts of what one GPX conversion produced.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GpxMergeSummary {
    pub nodes: usize,
    pub ways: usize,
}

/// Builds an OSM data set from the selected GPX elements. Ways carry the
/// track/route name and a `gpx:type` tag; waypoints become named nodes. The
/// negative ids make every primitive unsaved, so merging it into the active
/// layer gives them fresh ids.
pub fn gpx_to_data(gpx: &rosm_core::gpx::Gpx, options: GpxMergeOptions) -> (rosm_core::DataSet, GpxMergeSummary) {
    use rosm_core::model::{Node, Tags, Way};
    let mut data = rosm_core::DataSet::default();
    let mut ids = rosm_core::IdGenerator::default();
    let mut summary = GpxMergeSummary::default();

    let add_way = |points: &[rosm_core::gpx::GpxPoint],
                       name: Option<&str>,
                       kind: &str,
                       data: &mut rosm_core::DataSet,
                       ids: &mut rosm_core::IdGenerator,
                       summary: &mut GpxMergeSummary| {
        if points.len() < 2 {
            return;
        }
        let mut nodes = Vec::with_capacity(points.len());
        for point in points {
            let mut node = Node::new(ids.new_node(), point.lat, point.lon);
            node.modified = true;
            data.insert_node(node.clone());
            summary.nodes += 1;
            nodes.push(node.id);
        }
        let mut way = Way::new(ids.new_way());
        way.nodes = nodes;
        way.tags = Tags::new();
        way.tags.put("gpx:type", kind);
        if let Some(name) = name {
            way.tags.put("name", name);
        }
        way.modified = true;
        data.insert_way(way);
        summary.ways += 1;
    };

    if options.tracks {
        for track in &gpx.tracks {
            for segment in &track.segments {
                add_way(
                    segment,
                    track.name.as_deref(),
                    "track",
                    &mut data,
                    &mut ids,
                    &mut summary,
                );
            }
        }
    }
    if options.routes {
        for route in &gpx.routes {
            add_way(
                &route.points,
                route.name.as_deref(),
                "route",
                &mut data,
                &mut ids,
                &mut summary,
            );
        }
    }
    if options.waypoints {
        for waypoint in &gpx.waypoints {
            let mut node = Node::new(ids.new_node(), waypoint.lat, waypoint.lon);
            if let Some(name) = &waypoint.name {
                node.tags.put("name", name);
            }
            node.modified = true;
            data.insert_node(node);
            summary.nodes += 1;
        }
    }
    (data, summary)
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

    #[cfg(test)]
    pub fn kind_label(&self) -> &'static str {
        match self {
            Self::Imagery(imagery) => imagery.kind_label(),
            Self::Gpx(_) => "GPX",
        }
    }

    pub fn visible(&self) -> bool {
        match self {
            Self::Imagery(layer) => layer.visible,
            Self::Gpx(layer) => layer.visible,
        }
    }

    /// The tooltip detail: the source URL template or the GPX file path.
    pub fn detail(&self) -> String {
        match self {
            Self::Imagery(layer) => layer.url_template(),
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

    /// The layer's transparency, `0.0..=1.0`.
    pub fn opacity(&self) -> f32 {
        match self {
            Self::Imagery(layer) => layer.opacity,
            Self::Gpx(layer) => layer.opacity,
        }
    }

    pub fn set_opacity(&mut self, opacity: f32) {
        let opacity = opacity.clamp(0.0, 1.0);
        match self {
            Self::Imagery(layer) => layer.opacity = opacity,
            Self::Gpx(layer) => layer.opacity = opacity,
        }
    }
}

/// The three source kinds the Add imagery dialog offers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ImageryKind {
    #[default]
    Slippy,
    Wms,
    Template,
}

impl ImageryKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Slippy => "Slippy tiles",
            Self::Wms => "WMS",
            Self::Template => "Template",
        }
    }
}

/// The extra layers plus the add-layer dialogs.
pub struct Layers {
    pub items: Vec<Layer>,
    pub gpx_dialog: bool,
    pub gpx_path: String,
    /// The MergeGpxLayerDialog state: the layer index and conversion options.
    pub gpx_merge_dialog: bool,
    pub gpx_merge_index: Option<usize>,
    pub gpx_merge: GpxMergeOptions,
    pub imagery_dialog: bool,
    /// Which source kind the dialog is editing.
    pub imagery_kind: ImageryKind,
    /// The slippy/template URL, or the WMS base URL.
    pub imagery_url: String,
    /// The WMS `LAYERS`, `STYLES`, `FORMAT`, `VERSION`, `CRS` and transparency.
    pub imagery_wms_layers: String,
    pub imagery_wms_styles: String,
    pub imagery_wms_format: String,
    pub imagery_wms_version: String,
    pub imagery_wms_crs: String,
    pub imagery_wms_transparent: bool,
    /// The preset name for the URL, when it came from the service list.
    pub imagery_name: String,
    /// The built-in and installed imagery services.
    pub imagery_presets: Vec<crate::imagery::ImageryPreset>,
    /// JOSM's imagery provider catalogue, its cache and the picker state.
    pub imagery_catalogue: crate::imagery_catalogue::CatalogueState,
    /// Problems met while reading installed imagery XML files.
    pub imagery_warnings: Vec<String>,
    /// Providers hidden from the Add imagery dialog, by preset name.
    pub disabled_imagery: std::collections::BTreeSet<String>,
    /// Providers explicitly turned on that JOSM does not enable by default.
    pub enabled_imagery: std::collections::BTreeSet<String>,
    /// The provider URL added automatically when the app starts, if any.
    pub default_imagery: Option<String>,
    /// Tile cache entries kept per imagery layer.
    pub imagery_cache_tiles: usize,
    /// Show the tile under the pointer in a corner overlay.
    pub tile_info_visible: bool,
    /// Draw the tile boundaries of the visible imagery.
    pub tile_bounds_visible: bool,
    /// The on-disk tile cache shared by every imagery layer; `None` in tests
    /// and scripted runs that never configured one.
    pub tile_cache: Option<Arc<crate::tile_cache::TileCache>>,
    /// The last statistics walk of the cache, for the dialog.
    pub tile_cache_stats: crate::tile_cache::TileCacheStats,
    /// Whether the Imagery cache dialog is open.
    pub imagery_cache_dialog: bool,
    /// Whether the dialog is asking before deleting the cache.
    pub imagery_cache_confirm_clear: bool,
    /// The cache dialog's last result line.
    pub imagery_cache_message: Option<String>,
    /// True while a Ctrl+drag moves the imagery instead of the map or a tool.
    pub imagery_drag: bool,
    /// The explicit "Adjust imagery offset" drag mode, if one is running.
    pub imagery_adjust: Option<ImageryAdjust>,
    /// Saved offsets per provider id (a named bookmark, reused by the
    /// catalogue id).
    pub imagery_bookmarks: std::collections::BTreeMap<String, ImageryOffset>,
    /// Whether the imagery offset/bookmarks window is open.
    pub imagery_offset_dialog: bool,
    pub error: Option<String>,
}

impl Default for Layers {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            gpx_dialog: false,
            gpx_path: String::new(),
            gpx_merge_dialog: false,
            gpx_merge_index: None,
            gpx_merge: GpxMergeOptions::default(),
            imagery_dialog: false,
            imagery_kind: ImageryKind::default(),
            imagery_url: String::new(),
            imagery_wms_layers: String::new(),
            imagery_wms_styles: String::new(),
            imagery_wms_format: crate::imagery::WMS_DEFAULT_FORMAT.to_owned(),
            imagery_wms_version: crate::imagery::WMS_DEFAULT_VERSION.to_owned(),
            imagery_wms_crs: crate::imagery::WMS_DEFAULT_CRS.to_owned(),
            imagery_wms_transparent: true,
            imagery_name: String::new(),
            imagery_presets: crate::imagery::builtin_presets(),
            imagery_catalogue: crate::imagery_catalogue::CatalogueState::default(),
            imagery_warnings: Vec::new(),
            disabled_imagery: std::collections::BTreeSet::new(),
            enabled_imagery: std::collections::BTreeSet::new(),
            default_imagery: None,
            imagery_cache_tiles: 1024,
            tile_info_visible: false,
            tile_bounds_visible: false,
            tile_cache: None,
            tile_cache_stats: crate::tile_cache::TileCacheStats::default(),
            imagery_cache_dialog: false,
            imagery_cache_confirm_clear: false,
            imagery_cache_message: None,
            imagery_drag: false,
            imagery_adjust: None,
            imagery_bookmarks: std::collections::BTreeMap::new(),
            imagery_offset_dialog: false,
            error: None,
        }
    }
}

impl Layers {
    /// Replaces the built-in preset list with the built-ins plus every
    /// installed imagery XML entry (`ROSM_IMAGERY`, else the ROSM and JOSM
    /// copies).
    pub fn load_installed_imagery(&mut self) {
        let (presets, warnings) = crate::imagery::load_presets();
        self.imagery_presets = presets;
        self.imagery_warnings = warnings;
        // A default provider may have been disabled or removed; keep the
        // setting only while its URL still exists.
        if let Some(default) = &self.default_imagery
            && !self
                .imagery_presets
                .iter()
                .any(|preset| &preset.url == default)
        {
            self.default_imagery = None;
        }
    }

    /// The providers the Add imagery dialog lists.
    pub fn visible_imagery_presets(&self) -> Vec<&crate::imagery::ImageryPreset> {
        self.imagery_presets
            .iter()
            .filter(|preset| !self.disabled_imagery.contains(&preset.name))
            .collect()
    }

    /// Fills the dialog fields from a service preset, choosing the kind its
    /// URL parses into.
    pub fn apply_imagery_preset(&mut self, preset: &crate::imagery::ImageryPreset) {
        self.imagery_name = preset.name.clone();
        match preset.source() {
            Ok(ImagerySource::Wms(wms)) => {
                self.imagery_kind = ImageryKind::Wms;
                self.imagery_url = wms.base_url;
                self.imagery_wms_layers = wms.layers;
                self.imagery_wms_styles = wms.styles;
                self.imagery_wms_format = wms.format;
                self.imagery_wms_version = wms.version;
                self.imagery_wms_crs = wms.crs;
                self.imagery_wms_transparent = wms.transparent;
            }
            Ok(ImagerySource::Template { template }) => {
                self.imagery_kind = ImageryKind::Template;
                self.imagery_url = template;
            }
            Ok(ImagerySource::Slippy { template }) => {
                self.imagery_kind = ImageryKind::Slippy;
                self.imagery_url = template;
            }
            Err(_) => {
                self.imagery_kind = ImageryKind::Slippy;
                self.imagery_url = preset.url.clone();
            }
        }
    }

    /// The WMS source described by the dialog fields.
    pub fn imagery_wms(&self) -> crate::imagery::WmsSource {
        crate::imagery::WmsSource {
            base_url: self.imagery_url.trim().to_owned(),
            layers: self.imagery_wms_layers.trim().to_owned(),
            styles: self.imagery_wms_styles.trim().to_owned(),
            format: self.imagery_wms_format.trim().to_owned(),
            version: self.imagery_wms_version.trim().to_owned(),
            crs: self.imagery_wms_crs.trim().to_owned(),
            transparent: self.imagery_wms_transparent,
        }
    }

    /// Validates the dialog for its selected kind and returns the source to
    /// add. The dialog shows the error inline while it is typed.
    pub fn imagery_source_preview(&self) -> Result<ImagerySource, String> {
        let url = self.imagery_url.trim();
        match self.imagery_kind {
            ImageryKind::Slippy => {
                if url.is_empty() {
                    return Err("Enter a tile URL template".to_owned());
                }
                match ImagerySource::from_url(url)? {
                    source @ ImagerySource::Slippy { .. } => Ok(source),
                    _ => Err("A slippy URL needs {z}, {x} and {y}".to_owned()),
                }
            }
            ImageryKind::Wms => {
                let wms = self.imagery_wms();
                wms.validate()?;
                Ok(ImagerySource::Wms(wms))
            }
            ImageryKind::Template => {
                if url.is_empty() {
                    return Err("Enter a template URL".to_owned());
                }
                match ImagerySource::from_url(url)? {
                    source @ ImagerySource::Template { .. } => Ok(source),
                    ImagerySource::Wms(_) => {
                        Err("This is a WMS URL; choose the WMS kind".to_owned())
                    }
                    ImagerySource::Slippy { .. } => {
                        Err("This is a slippy URL; choose the Slippy kind".to_owned())
                    }
                }
            }
        }
    }

    pub fn set_imagery_enabled(&mut self, name: &str, enabled: bool) {
        self.set_catalogue_imagery_enabled(name, true, enabled);
    }

    /// Whether a provider is enabled: an explicit user choice wins, then the
    /// provider's own default. JOSM enables only the entries flagged
    /// `default`; the built-in/XML presets have no flag and stay enabled.
    pub fn imagery_provider_enabled(&self, name: &str, default: bool) -> bool {
        if self.enabled_imagery.contains(name) {
            true
        } else if self.disabled_imagery.contains(name) {
            false
        } else {
            default
        }
    }

    /// Records one explicit provider checkbox choice. The two sets keep only
    /// the choices that differ from the default, so a reset is a clear.
    pub fn set_catalogue_imagery_enabled(&mut self, name: &str, default: bool, enabled: bool) {
        match (enabled, default) {
            (true, true) | (false, false) => {
                self.enabled_imagery.remove(name);
                self.disabled_imagery.remove(name);
            }
            (true, false) => {
                self.disabled_imagery.remove(name);
                self.enabled_imagery.insert(name.to_owned());
            }
            (false, true) => {
                self.enabled_imagery.remove(name);
                self.disabled_imagery.insert(name.to_owned());
            }
        }
    }

    /// Clears the explicit choices for the JOSM catalogue providers so their
    /// `default` flags apply again. Choices for the XML/built-in presets stay.
    pub fn reset_imagery_defaults(&mut self, entries: &[crate::imagery_catalogue::Entry]) {
        for entry in entries {
            self.disabled_imagery.remove(&entry.name);
            self.enabled_imagery.remove(&entry.name);
        }
    }

    /// Enables every catalogue provider (screenshot hook for the dense
    /// "every provider" layout case).
    pub fn enable_all_catalogue_imagery(&mut self, entries: &[crate::imagery_catalogue::Entry]) {
        for entry in entries {
            self.set_catalogue_imagery_enabled(&entry.name, entry.default, true);
        }
    }


    /// Sets the provider added at startup (by URL).
    pub fn set_default_imagery(&mut self, url: Option<&str>) {
        self.default_imagery = url.map(str::to_owned);
    }

    /// Adds the configured default provider when it is not open yet.
    pub fn add_default_imagery(&mut self) -> Option<usize> {
        let url = self.default_imagery.clone()?;
        if self
            .items
            .iter()
            .any(|layer| matches!(layer, Layer::Imagery(imagery) if imagery.url_template() == url))
        {
            return None;
        }
        let name = self
            .imagery_presets
            .iter()
            .find(|preset| preset.url == url)
            .map(|preset| preset.name.clone())
            .unwrap_or_else(|| url.clone());
        self.add_imagery_named(&name, &url).ok()
    }

    /// Applies a new per-layer tile cache size to every imagery layer.
    pub fn set_imagery_cache_tiles(&mut self, max_tiles: usize) {
        self.imagery_cache_tiles = max_tiles.max(16);
        for layer in &mut self.items {
            if let Layer::Imagery(imagery) = layer {
                imagery.set_max_tiles(self.imagery_cache_tiles);
            }
        }
    }

    /// Empties every imagery tile cache; the next frame fetches again.
    pub fn clear_imagery_caches(&mut self) {
        for layer in &mut self.items {
            if let Layer::Imagery(imagery) = layer {
                imagery.retry_tiles();
            }
        }
    }

    /// The number of cached tiles over all imagery layers.
    pub fn cached_imagery_tiles(&self) -> usize {
        self.items
            .iter()
            .map(|layer| match layer {
                Layer::Imagery(imagery) => imagery.cached_tiles(),
                _ => 0,
            })
            .sum()
    }

    /// Installs the on-disk tile cache and reads its statistics.
    pub fn init_tile_cache(&mut self, root: PathBuf) {
        self.tile_cache = Some(Arc::new(crate::tile_cache::TileCache::new(root)));
        self.refresh_tile_cache_stats();
    }

    /// The fetcher new imagery layers use: the cached one when a cache is
    /// installed, the plain HTTP fetcher otherwise.
    pub fn tile_fetcher(&self) -> Rc<dyn TileFetcher> {
        match &self.tile_cache {
            Some(cache) => Rc::new(crate::tile_cache::CachedTileFetcher::new(cache.clone())),
            None => Rc::new(HttpTileFetcher),
        }
    }

    /// Re-reads the cache directory's tile count and size.
    pub fn refresh_tile_cache_stats(&mut self) {
        self.tile_cache_stats = self
            .tile_cache
            .as_ref()
            .map(|cache| cache.stats())
            .unwrap_or_default();
    }

    /// Deletes every cached tile file (never config or plugins), updates the
    /// statistics and drops the in-memory textures so the next frame fetches.
    pub fn clear_tile_cache(&mut self) {
        let Some(cache) = self.tile_cache.clone() else {
            return;
        };
        match cache.clear() {
            Ok(removed) => {
                self.imagery_cache_message =
                    Some(format!("Cleared {}", removed.summary()));
            }
            Err(error) => self.imagery_cache_message = Some(error),
        }
        self.refresh_tile_cache_stats();
        self.clear_imagery_caches();
    }

    /// Deletes the cached tiles of the current view at `z` and returns the
    /// count, or an error line for the dialog.
    pub fn clear_tile_cache_view(&mut self, z: u32, x0: u32, y0: u32, x1: u32, y1: u32) {
        let Some(cache) = self.tile_cache.clone() else {
            return;
        };
        match cache.clear_view(z, x0, y0, x1, y1) {
            Ok(removed) => {
                self.imagery_cache_message = Some(format!(
                    "Cleared {removed} tile(s) in view"
                ));
            }
            Err(error) => self.imagery_cache_message = Some(error),
        }
        self.refresh_tile_cache_stats();
        self.clear_imagery_caches();
    }

    /// Whether a Ctrl+drag has an imagery layer to move.
    pub fn has_visible_imagery(&self) -> bool {
        self.items
            .iter()
            .any(|layer| matches!(layer, Layer::Imagery(imagery) if imagery.visible))
    }

    /// The topmost visible imagery layer, the one a Ctrl+drag moves.
    pub fn topmost_imagery_mut(&mut self) -> Option<&mut ImageryLayer> {
        self.items.iter_mut().rev().find_map(|layer| match layer {
            Layer::Imagery(imagery) if imagery.visible => Some(imagery),
            _ => None,
        })
    }

    /// The topmost visible imagery layer, read-only.
    pub fn topmost_imagery(&self) -> Option<&ImageryLayer> {
        self.items.iter().rev().find_map(|layer| match layer {
            Layer::Imagery(imagery) if imagery.visible => Some(imagery),
            _ => None,
        })
    }

    /// The index of the topmost visible imagery layer.
    pub fn topmost_imagery_index(&self) -> Option<usize> {
        self.items.iter().enumerate().rev().find_map(|(index, layer)| {
            matches!(layer, Layer::Imagery(imagery) if imagery.visible).then_some(index)
        })
    }

    /// The imagery layer an offset action targets: the one in the drag mode,
    /// else `preferred` when it is imagery, else the topmost visible one.
    pub fn offset_target(&self, preferred: Option<usize>) -> Option<usize> {
        if let Some(adjust) = self.imagery_adjust {
            return Some(adjust.layer);
        }
        preferred
            .filter(|index| matches!(self.items.get(*index), Some(Layer::Imagery(_))))
            .or_else(|| self.topmost_imagery_index())
    }

    /// Moves the offset-mode layer by a screen drag, leaving the map and the
    /// OSM data untouched.
    pub fn drag_adjust_offset(&mut self, map: &MapView, delta: egui::Vec2) -> bool {
        let Some(adjust) = self.imagery_adjust else {
            return false;
        };
        let (east, north) = map.imagery_offset_metres(delta);
        match self.items.get_mut(adjust.layer) {
            Some(Layer::Imagery(imagery)) => {
                imagery.nudge_offset(east, north);
                true
            }
            _ => false,
        }
    }

    /// Moves the topmost visible imagery layer by a screen drag. The map and the
    /// OSM data are untouched: only the layer's metre offset changes.
    pub fn drag_imagery_offset(&mut self, map: &MapView, delta: egui::Vec2) -> bool {
        let (east, north) = map.imagery_offset_metres(delta);
        let Some(imagery) = self.topmost_imagery_mut() else {
            return false;
        };
        imagery.nudge_offset(east, north);
        true
    }

    /// Adds an imagery layer using the real HTTP fetcher. The URL is parsed
    /// into a slippy, WMS or generic source first; an unusable one is an error.
    pub fn add_imagery(&mut self, url: &str) -> Result<usize, String> {
        let fetcher = self.tile_fetcher();
        self.add_imagery_with(url, fetcher)
    }

    /// Adds an imagery layer with a preset name and the real HTTP fetcher.
    pub fn add_imagery_named(&mut self, name: &str, url: &str) -> Result<usize, String> {
        let source = ImagerySource::from_url(url)?;
        let attribution = self
            .imagery_presets
            .iter()
            .find(|preset| preset.name == name && preset.url == url)
            .and_then(|preset| preset.attribution.clone())
            .unwrap_or_default();
        let fetcher = self.tile_fetcher();
        let index = self.add_imagery_source(name, source, fetcher);
        if let Some(Layer::Imagery(layer)) = self.items.get_mut(index) {
            layer.attribution = attribution;
        }
        Ok(index)
    }

    /// Adds an imagery layer with an injected fetcher (tests).
    pub fn add_imagery_with(
        &mut self,
        url: &str,
        fetcher: Rc<dyn TileFetcher>,
    ) -> Result<usize, String> {
        let source = ImagerySource::from_url(url)?;
        Ok(self.add_imagery_source(&imagery_name(url), source, fetcher))
    }

    /// Adds a layer from a source that has already been validated.
    pub fn add_imagery_source(
        &mut self,
        name: &str,
        source: ImagerySource,
        fetcher: Rc<dyn TileFetcher>,
    ) -> usize {
        let mut layer = ImageryLayer::with_source(name, source, fetcher);
        layer.max_tiles = self.imagery_cache_tiles.max(16);
        self.items.push(Layer::Imagery(layer));
        self.items.len() - 1
    }

    /// Imports a GPX file as a new layer.
    pub fn import_gpx(&mut self, path: &Path) -> Result<usize, String> {
        let layer = GpxLayer::from_file(path)?;
        self.items.push(Layer::Gpx(layer));
        Ok(self.items.len() - 1)
    }

    /// Writes one GPX layer to `path` (gzip-compressed when it ends in `.gz`).
    pub fn save_gpx_layer_to(&mut self, index: usize, path: &Path) -> Result<(), String> {
        let Some(Layer::Gpx(layer)) = self.items.get(index) else {
            return Err("No such GPX layer".to_owned());
        };
        rosm_core::gpx::write_file(path, &layer.gpx)
            .map_err(|error| format!("Could not save {}: {error}", path.display()))?;
        if let Some(Layer::Gpx(layer)) = self.items.get_mut(index) {
            layer.path = Some(path.to_path_buf());
        }
        Ok(())
    }

    pub fn remove(&mut self, index: usize) {
        if index < self.items.len() {
            self.items.remove(index);
        }
    }

    /// Draws one imagery layer's visible tiles, fetching at most
    /// `max_fetches` new ones. Returns whether the layer was imagery and
    /// visible, so a test can prove the dock order reaches the compositor.
    pub fn paint_imagery(
        &mut self,
        ctx: &egui::Context,
        painter: &Painter,
        rect: Rect,
        map: &MapView,
        index: usize,
    ) -> bool {
        let Some(Layer::Imagery(imagery)) = self.items.get_mut(index) else {
            return false;
        };
        if !imagery.visible {
            return false;
        }
        imagery.paint(ctx, painter, rect, map, 4);
        true
    }
}

impl RosmApp {
    /// Adds the imagery source typed in the dialog.
    pub fn add_imagery_layer(&mut self) {
        let source = match self.layers.imagery_source_preview() {
            Ok(source) => source,
            Err(error) => {
                self.layers.error = Some(error);
                return;
            }
        };
        let preset_name = self.layers.imagery_name.trim().to_owned();
        let name = if preset_name.is_empty() {
            imagery_name(self.layers.imagery_url.trim())
        } else {
            preset_name
        };
        let fetcher = self.layers.tile_fetcher();
        self.layers.add_imagery_source(&name, source, fetcher);
        if let Some(crate::layers::Layer::Imagery(_)) = self.layers.items.last() {
            crate::layer_dock::place_new_layer(
                self,
                crate::layer_dock::LayerRef::Extra(self.layers.items.len() - 1),
            );
        }
        self.layers.imagery_dialog = false;
        self.layers.imagery_name.clear();
        self.layers.error = None;
        self.shell.set_status(self.shell.tf("Added imagery layer {0}", &[&name]));
    }

    /// Imagery menu → Add imagery…: the catalogue picker.
    pub fn open_imagery_picker(&mut self) {
        self.layers.imagery_catalogue.picker_open = true;
        self.layers.imagery_catalogue.picker_center = None;
        self.layers.imagery_catalogue.picker_show_all = false;
        self.layers.imagery_catalogue.picker_scroll_end = false;
        self.refresh_imagery_suggestions();
        self.shell.set_status(self.shell.t("Choose an imagery provider"));
    }

    /// Recomputes the picker's "Suggested for this location" list when the
    /// view centre or the downloaded extent moved (the picker may stay open
    /// while the map pans or downloads).
    pub fn refresh_imagery_suggestions(&mut self) {
        let center = (self.map.center_lat, self.map.center_lon);
        let extent = self.downloaded_extent_rects();
        let zoom = crate::layers::tile_zoom(self.map.zoom);
        if self.layers.imagery_catalogue.picker_center == Some(center)
            && self.layers.imagery_catalogue.picker_extent == extent
            && self.layers.imagery_catalogue.picker_zoom == Some(zoom)
        {
            return;
        }
        self.layers.imagery_catalogue.picker_center = Some(center);
        self.layers.imagery_catalogue.picker_extent = extent.clone();
        self.layers.imagery_catalogue.picker_zoom = Some(zoom);
        let show_all = self.layers.imagery_catalogue.picker_show_all;
        let codes = crate::territories::country_codes_at(center.0, center.1);
        self.layers.imagery_catalogue.picker_country =
            crate::territories::primary_country(&codes).map(str::to_owned);
        let entries = &self.layers.imagery_catalogue.catalogue.entries;
        let mut suggested = crate::imagery_catalogue::suggestions(
            entries,
            self.layers.imagery_catalogue.picker_country.as_deref(),
            Some(center),
            &extent,
            show_all,
        );
        // A provider outside its zoom range cannot be used at this view.
        suggested.retain(|index| entries[*index].available_at_zoom(zoom));
        self.layers.imagery_catalogue.picker_suggested = suggested;
    }

    /// The active data layer's downloaded areas as lon/lat rectangles, for
    /// the imagery coverage filter. Empty when the layer has no known extent.
    pub fn downloaded_extent_rects(&self) -> Vec<crate::imagery_catalogue::GeoRect> {
        self.data_layers
            .active_layer()
            .map(|layer| {
                layer
                    .extent
                    .areas()
                    .iter()
                    .map(|bounds| {
                        crate::imagery_catalogue::GeoRect::new(
                            bounds.min_lon,
                            bounds.min_lat,
                            bounds.max_lon,
                            bounds.max_lat,
                        )
                    })
                    .collect()
            })
            .unwrap_or_default()
    }


    /// Imagery menu → Imagery preferences: Preferences on its Imagery tab.
    pub fn open_imagery_preferences(&mut self) {
        self.open_preferences();
        self.shell.preferences.tab = crate::ui::preferences::PreferencesTab::Imagery;
    }

    /// The imagery row/menu action: starts the offset drag mode, or commits it
    /// when it is already running (a menu toggle).
    pub fn toggle_imagery_adjust(&mut self, preferred: Option<usize>) {
        if self.layers.imagery_adjust.is_some() {
            self.commit_imagery_adjust();
        } else {
            self.begin_imagery_adjust(preferred);
        }
    }

    /// Enters the offset drag mode for one imagery layer and opens the offset
    /// window. Returns whether a layer was found.
    pub fn begin_imagery_adjust(&mut self, preferred: Option<usize>) -> bool {
        let Some(index) = self.layers.offset_target(preferred) else {
            self.shell
                .set_status(self.shell.t("Open an imagery layer first"));
            return false;
        };
        let start = match self.layers.items.get(index) {
            Some(Layer::Imagery(imagery)) => imagery.offset,
            _ => ImageryOffset::default(),
        };
        self.layers.imagery_adjust = Some(ImageryAdjust { layer: index, start });
        self.layers.imagery_offset_dialog = true;
        self.shell.set_status(self.shell.t(
            "Adjusting the imagery offset: drag the map, Enter commits, Esc cancels",
        ));
        true
    }

    /// Ends the drag mode keeping the current offset (Enter, menu toggle or a
    /// tool change). Returns whether a mode was running.
    pub fn commit_imagery_adjust(&mut self) -> bool {
        let Some(adjust) = self.layers.imagery_adjust.take() else {
            return false;
        };
        if let Some(Layer::Imagery(imagery)) = self.layers.items.get(adjust.layer) {
            self.shell.set_status(self.shell.tf(
                "Imagery offset committed: E {0} m, N {1} m",
                &[
                    &format!("{:.1}", imagery.offset.east),
                    &format!("{:.1}", imagery.offset.north),
                ],
            ));
        }
        true
    }

    /// Esc: ends the drag mode and puts the offset back where it started.
    /// Returns whether a mode was running.
    pub fn cancel_imagery_adjust(&mut self) -> bool {
        let Some(adjust) = self.layers.imagery_adjust.take() else {
            return false;
        };
        if let Some(Layer::Imagery(imagery)) = self.layers.items.get_mut(adjust.layer) {
            imagery.offset = adjust.start;
        }
        self.shell.set_status(self.shell.t("Imagery offset restored"));
        true
    }

    /// Puts the target imagery back at zero and makes that the value Esc
    /// restores too, so cancelling does not bring the old offset back.
    pub fn reset_imagery_offset(&mut self, preferred: Option<usize>) {
        let Some(index) = self.layers.offset_target(preferred) else {
            self.shell
                .set_status(self.shell.t("Open an imagery layer first"));
            return;
        };
        if let Some(Layer::Imagery(imagery)) = self.layers.items.get_mut(index) {
            imagery.reset_offset();
        }
        if let Some(adjust) = self.layers.imagery_adjust.as_mut() {
            adjust.start = ImageryOffset::default();
        }
        self.shell.set_status(self.shell.t("Imagery offset reset"));
    }

    /// Saves the target layer's offset as the named bookmark of its provider
    /// (the catalogue id). The bookmark list applies or deletes them.
    pub fn save_imagery_offset_bookmark(&mut self, preferred: Option<usize>) {
        let Some(index) = self.layers.offset_target(preferred) else {
            self.shell
                .set_status(self.shell.t("Open an imagery layer first"));
            return;
        };
        let Some(Layer::Imagery(imagery)) = self.layers.items.get(index) else {
            return;
        };
        let key = imagery.provider_id.clone();
        let offset = imagery.offset;
        self.layers.imagery_bookmarks.insert(key.clone(), offset);
        self.remember_ui_settings();
        self.shell.set_status(self.shell.tf(
            "Saved offset bookmark {0}: E {1} m, N {2} m",
            &[
                &key,
                &format!("{:.1}", offset.east),
                &format!("{:.1}", offset.north),
            ],
        ));
    }

    /// Applies a saved bookmark to the target imagery layer.
    pub fn apply_imagery_offset_bookmark(&mut self, key: &str) {
        let Some(offset) = self.layers.imagery_bookmarks.get(key).copied() else {
            return;
        };
        let Some(index) = self.layers.offset_target(None) else {
            self.shell
                .set_status(self.shell.t("Open an imagery layer first"));
            return;
        };
        if let Some(Layer::Imagery(imagery)) = self.layers.items.get_mut(index) {
            imagery.offset = offset;
        }
        let key = key.to_owned();
        self.shell
            .set_status(self.shell.tf("Applied offset bookmark {0}", &[&key]));
    }

    pub fn delete_imagery_offset_bookmark(&mut self, key: &str) {
        if self.layers.imagery_bookmarks.remove(key).is_some() {
            self.remember_ui_settings();
            let key = key.to_owned();
            self.shell
                .set_status(self.shell.tf("Deleted offset bookmark {0}", &[&key]));
        }
    }

    /// Imagery menu → Update imagery list: fetch the JOSM index in the
    /// background. Scripted and headless runs never touch the network.
    pub fn update_imagery_catalogue(&mut self) {
        if self.headless || !self.persist_ui_settings {
            self.layers.imagery_catalogue.message =
                Some("The imagery list is not fetched in headless runs".to_owned());
            return;
        }
        if self.layers.imagery_catalogue.cache_path.is_none() {
            self.layers.imagery_catalogue.cache_path = crate::imagery_catalogue::default_cache_path();
        }
        if self.layers.imagery_catalogue.start_fetch() {
            self.shell.set_status(self.shell.t("Updating the imagery list…"));
        } else {
            self.shell.set_status(self.shell.t("The imagery list is already updating"));
        }
    }

    /// Adds one provider from the catalogue or picker as an imagery layer.
    pub fn add_imagery_catalogue_entry(&mut self, index: usize) {
        let Some(entry) = self
            .layers
            .imagery_catalogue
            .catalogue
            .entries
            .get(index)
            .cloned()
        else {
            return;
        };
        if let Err(reason) = entry.availability() {
            self.layers.error = Some(reason.clone());
            self.shell.set_status(reason);
            return;
        }
        let zoom = crate::layers::tile_zoom(self.map.zoom);
        if let Err(reason) = entry.zoom_availability(zoom) {
            self.layers.error = Some(reason.clone());
            self.shell.set_status(reason);
            return;
        }
        if !self
            .layers
            .imagery_provider_enabled(&entry.name, entry.default)
        {
            let reason = self
                .shell
                .t("Enable it in Imagery preferences first")
                .to_owned();
            self.layers.error = Some(reason.clone());
            self.shell.set_status(reason);
            return;
        }
        match self.layers.add_imagery_named(&entry.name, &entry.rosm_url()) {
            Ok(index) => {
                if let Some(crate::layers::Layer::Imagery(layer)) =
                    self.layers.items.get_mut(index)
                {
                    layer.provider_id = entry.id.clone();
                    layer.attribution = entry.attribution.clone().unwrap_or_default();
                    if !entry.subdomains.is_empty() {
                        layer.subdomains = entry.subdomains.clone();
                    }
                }
                crate::layer_dock::place_new_layer(self, crate::layer_dock::LayerRef::Extra(index));
                self.layers.error = None;
                self.shell
                    .set_status(self.shell.tf("Added imagery layer {0}", &[&entry.name]));
            }
            Err(error) => {
                self.shell.set_status(error.clone());
                self.layers.error = Some(error);
            }
        }
    }

    /// Opens MergeGpxLayerDialog for one GPX layer.
    pub fn open_gpx_merge_dialog(&mut self, index: usize) {
        if !matches!(self.layers.items.get(index), Some(Layer::Gpx(_))) {
            self.shell.set_status(self.shell.t("Choose a GPX layer to convert"));
            return;
        }
        self.layers.gpx_merge_dialog = true;
        self.layers.gpx_merge_index = Some(index);
        self.layers.gpx_merge = GpxMergeOptions::default();
        self.shell.set_status(self.shell.t("Convert the GPX layer into OSM data"));
    }

    /// Converts the chosen GPX layer with the dialog's options into the active
    /// data layer as one undoable merge and removes the GPX layer.
    pub fn merge_gpx_layer(&mut self) -> Result<(), String> {
        let Some(index) = self.layers.gpx_merge_index else {
            return Err("Choose a GPX layer".to_owned());
        };
        let Some(Layer::Gpx(layer)) = self.layers.items.get(index) else {
            return Err("The GPX layer is gone".to_owned());
        };
        let gpx = layer.gpx.clone();
        let name = layer.name.clone();
        let options = self.layers.gpx_merge;
        let (source, summary) = gpx_to_data(&gpx, options);
        if summary.nodes == 0 && summary.ways == 0 {
            return Err("Nothing selected to convert".to_owned());
        }
        self.editor
            .merge_layer(&source)
            .map_err(|error| error.to_string())?;
        self.dirty = true;
        self.layer_order
            .remove(crate::layer_dock::LayerRef::Extra(index));
        self.layers.items.remove(index);
        self.layers.gpx_merge_dialog = false;
        self.layers.gpx_merge_index = None;
        self.invalidate_caches();
        self.shell.set_status(self.shell.tf("Converted {0}: {1} node(s), {2} way(s)", &[&name, &summary.nodes, &summary.ways]));
        Ok(())
    }

    /// Imports the GPX path typed in the dialog.
    pub fn import_gpx_layer(&mut self) {
        let path = PathBuf::from(self.layers.gpx_path.trim());
        if path.as_os_str().is_empty() {
            self.layers.error = Some("Enter a GPX file path".to_owned());
            return;
        }
        match self.layers.import_gpx(&path) {
            Ok(index) => {
                crate::layer_dock::place_new_layer(
                    self,
                    crate::layer_dock::LayerRef::Extra(index),
                );
                self.layers.gpx_dialog = false;
                self.layers.error = None;
                self.shell.set_status(self.shell.tf("Imported {0}", &[&path.display()]));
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

/// A stable bookmark key from a provider name when no catalogue id is known.
pub fn provider_slug(name: &str) -> String {
    let slug: String = name
        .trim()
        .to_ascii_lowercase()
        .chars()
        .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '-' })
        .collect();
    let slug = slug.trim_matches('-').to_owned();
    if slug.is_empty() {
        "imagery".to_owned()
    } else {
        slug
    }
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

#[cfg(test)]
pub(crate) mod test_support {
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::thread::{self, JoinHandle};
    use std::time::Duration;

    /// A 256x256 solid-colour PNG, big enough to fill a tile.
    pub fn solid_png(size: u32, rgba: [u8; 4]) -> Vec<u8> {
        let image = image::RgbaImage::from_pixel(size, size, image::Rgba(rgba));
        let mut bytes = Vec::new();
        image
            .write_to(
                &mut std::io::Cursor::new(&mut bytes),
                image::ImageFormat::Png,
            )
            .unwrap();
        bytes
    }

    /// A tiny HTTP server for one tile template. It answers every tile request
    /// with the PNG and refuses requests without an identifying `User-Agent`,
    /// like the public OSM tile servers do. The request headers are recorded so
    /// a test can assert that the ROSM agent was sent.
    pub struct MockTileServer {
        base_url: String,
        stop: Arc<AtomicBool>,
        requests: Arc<Mutex<Vec<String>>>,
        handle: Option<JoinHandle<()>>,
    }

    impl MockTileServer {
        pub fn start(png: Vec<u8>) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock tile server");
            listener.set_nonblocking(true).expect("nonblocking listener");
            let port = listener.local_addr().expect("local address").port();
            let stop = Arc::new(AtomicBool::new(false));
            let requests = Arc::new(Mutex::new(Vec::new()));
            let thread_stop = stop.clone();
            let thread_requests = requests.clone();
            let handle = thread::spawn(move || {
                while !thread_stop.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            serve(&mut stream, &png, &thread_requests);
                        }
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(2));
                        }
                        Err(_) => break,
                    }
                }
            });
            Self {
                base_url: format!("http://127.0.0.1:{port}"),
                stop,
                requests,
                handle: Some(handle),
            }
        }

        /// The base URL plus a template, e.g. `server.url("/{z}/{x}/{y}.png")`.
        pub fn url(&self, template: &str) -> String {
            format!("{}{}", self.base_url, template)
        }

        pub fn request_headers(&self) -> Vec<String> {
            self.requests.lock().expect("requests lock").clone()
        }
    }

    fn serve(stream: &mut TcpStream, png: &[u8], requests: &Mutex<Vec<String>>) {
        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
        let mut buffer = [0u8; 4096];
        let read = stream.read(&mut buffer).unwrap_or(0);
        let request = String::from_utf8_lossy(&buffer[..read]).into_owned();
        requests.lock().expect("requests lock").push(request.clone());
        let path = request
            .lines()
            .next()
            .and_then(|line| line.split_whitespace().nth(1))
            .unwrap_or("/");
        // A tile server that moved the resource: ureq must follow the 302.
        if path.starts_with("/redirect") {
            let response = b"HTTP/1.1 302 Found\r\nLocation: /real.png\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
            let _ = stream.write_all(response);
            let _ = stream.flush();
            return;
        }
        // An empty 200: the fetcher must report it, not decode no bytes.
        if path.starts_with("/empty") {
            let response = b"HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
            let _ = stream.write_all(response);
            let _ = stream.flush();
            return;
        }
        // A response that claims to be larger than the tile cap, without
        // sending the body: the fetcher refuses it from the header alone.
        if path.starts_with("/huge") {
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                super::MAX_TILE_BYTES + 1
            );
            let _ = stream.write_all(response.as_bytes());
            let _ = stream.flush();
            return;
        }
        let user_agent = request
            .lines()
            .find(|line| line.to_ascii_lowercase().starts_with("user-agent:"))
            .unwrap_or_default()
            .to_ascii_lowercase();
        // Require an identifying agent, not ureq's generic default.
        let (status, body): (&str, &[u8]) = if user_agent.contains("rosm") {
            ("200 OK", png)
        } else {
            ("403 Forbidden", b"missing identifying User-Agent")
        };
        let mut response = format!(
            "HTTP/1.1 {status}\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .into_bytes();
        response.extend_from_slice(body);
        let _ = stream.write_all(&response);
        let _ = stream.flush();
    }

    impl Drop for MockTileServer {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            if let Some(handle) = self.handle.take() {
                let _ = handle.join();
            }
        }
    }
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
    fn a_generic_template_fills_corner_size_and_projection_placeholders() {
        let layer = ImageryLayer::new(
            "template",
            "https://tiles.test/get?minx={minx}&miny={miny}&maxx={maxx}&maxy={maxy}\
             &w={width}&h={height}&proj={proj}&srs={srs}",
            fake(),
        );
        let url = layer.tile_url(1, 1, 1);
        assert!(url.contains("minx=0.000000"), "{url}");
        assert!(url.contains("miny=-20037508.342789"), "{url}");
        assert!(url.contains("maxx=20037508.342789"), "{url}");
        assert!(url.contains("maxy=0.000000"), "{url}");
        assert!(url.contains("w=256&h=256"), "{url}");
        assert!(url.contains("proj=EPSG:3857"), "{url}");
        assert!(url.contains("srs=EPSG:3857"), "{url}");
    }

    #[test]
    fn a_non_http_source_is_never_fetched() {
        let ctx = egui::Context::default();
        let fetcher = fake();
        let mut layer =
            ImageryLayer::new("file", "file:///tmp/{z}/{x}/{y}.png", fetcher.clone());
        let map = MapView::default();
        let rect = Rect::from_min_size(Pos2::ZERO, egui::vec2(640.0, 480.0));
        let mut output = ctx.run_ui(Default::default(), |ui| {
            layer.paint(ui.ctx(), ui.painter(), rect, &map, 4);
        });
        output.textures_delta.clear();
        assert!(fetcher.calls.borrow().is_empty(), "nothing was fetched");
        let error = layer.last_error.as_deref().expect("the scheme is reported");
        assert!(error.contains("http(s)"), "{error}");
    }

    #[test]
    fn tile_url_expands_s_subdomains_deterministically() {
        let layer = ImageryLayer::new(
            "test",
            "https://{s}.tiles.test/{z}/{x}/{y}.png",
            fake(),
        );
        let first = layer.tile_url(3, 4, 5);
        let second = layer.tile_url(3, 4, 5);
        assert_eq!(first, second, "a tile keeps its host on every retry");
        let host = first
            .trim_start_matches("https://")
            .split('.')
            .next()
            .unwrap();
        assert!(["a", "b", "c"].contains(&host), "{first}");
        // Neighbouring tiles spread over the available hosts.
        let hosts: std::collections::HashSet<String> = (0..6)
            .map(|x| {
                layer
                    .tile_url(3, x, 5)
                    .trim_start_matches("https://")
                    .split('.')
                    .next()
                    .unwrap()
                    .to_owned()
            })
            .collect();
        assert!(hosts.len() > 1, "{hosts:?}");
    }

    #[test]
    fn a_failed_tile_is_reported_and_can_be_retried() {
        struct BrokenFetcher;
        impl TileFetcher for BrokenFetcher {
            fn fetch(&self, _url: &str) -> Result<Vec<u8>, String> {
                Err("connection refused".to_owned())
            }
        }
        let ctx = egui::Context::default();
        let mut layer = ImageryLayer::new(
            "broken",
            "https://tiles.test/{z}/{x}/{y}.png",
            Rc::new(BrokenFetcher),
        );
        let map = MapView::default();
        let rect = Rect::from_min_size(Pos2::ZERO, egui::vec2(640.0, 480.0));
        let mut output = ctx.run_ui(Default::default(), |ui| {
            layer.paint(ui.ctx(), ui.painter(), rect, &map, 8);
        });
        output.textures_delta.clear();
        assert!(layer.cached_tiles() > 0);
        let error = layer.last_error.as_deref().expect("the fetch error is kept");
        assert!(error.contains("connection refused"), "{error}");
        assert!(error.contains("https://tiles.test/"), "{error}");

        layer.retry_tiles();
        assert_eq!(layer.cached_tiles(), 0);
        assert_eq!(layer.last_error, None);
    }

    #[test]
    fn a_non_image_response_is_reported() {
        let ctx = egui::Context::default();
        let fetcher = Rc::new(FakeFetcher {
            calls: RefCell::new(Vec::new()),
            bytes: b"<html>not an image</html>".to_vec(),
        });
        let mut layer =
            ImageryLayer::new("html", "https://tiles.test/{z}/{x}/{y}.png", fetcher);
        let map = MapView::default();
        let rect = Rect::from_min_size(Pos2::ZERO, egui::vec2(640.0, 480.0));
        let mut output = ctx.run_ui(Default::default(), |ui| {
            layer.paint(ui.ctx(), ui.painter(), rect, &map, 8);
        });
        output.textures_delta.clear();
        let error = layer.last_error.as_deref().expect("decode error is kept");
        assert!(error.contains("not a PNG/JPEG"), "{error}");
    }

    #[test]
    fn the_real_fetcher_downloads_a_tile_from_a_local_server_with_its_user_agent() {
        let server =
            super::test_support::MockTileServer::start(super::test_support::solid_png(
                256,
                [240, 0, 240, 255],
            ));
        let ctx = egui::Context::default();
        let mut layer = ImageryLayer::new(
            "mock",
            server.url("/{z}/{x}/{y}.png"),
            Rc::new(HttpTileFetcher),
        );
        let map = MapView::default();
        let rect = Rect::from_min_size(Pos2::ZERO, egui::vec2(640.0, 480.0));
        let mut output = ctx.run_ui(Default::default(), |ui| {
            layer.paint(ui.ctx(), ui.painter(), rect, &map, 8);
        });
        output.textures_delta.clear();
        assert_eq!(layer.last_error, None);
        assert!(layer.cached_tiles() > 0, "the mock server served a tile");
        let headers = server.request_headers();
        assert!(!headers.is_empty());
        assert!(
            headers.iter().any(|request| request
                .lines()
                .any(|line| line.to_ascii_lowercase().starts_with("user-agent:")
                    && line.to_ascii_lowercase().contains("rosm"))),
            "the tile request identifies ROSM: {headers:?}"
        );
        assert!(
            headers
                .iter()
                .any(|request| request.starts_with("GET /")
                    && request.lines().next().is_some_and(|line| line.contains(".png"))),
            "{headers:?}"
        );
    }

    #[test]
    fn an_empty_tile_response_is_an_error_not_an_empty_layer() {
        let server = super::test_support::MockTileServer::start(Vec::new());
        let error = HttpTileFetcher
            .fetch(&server.url("/empty/0/0.png"))
            .unwrap_err();
        assert!(error.contains("empty body"), "{error}");
    }

    #[test]
    #[ignore = "network: fetches a tile from tile.openstreetmap.org"]
    fn a_public_tile_source_fetches_and_decodes_a_tile() {
        let layer = ImageryLayer::new(
            "osm",
            "https://tile.openstreetmap.org/{z}/{x}/{y}.png",
            Rc::new(HttpTileFetcher),
        );
        let url = layer.tile_url(0, 0, 0);
        let bytes = HttpTileFetcher.fetch(&url).expect("the public tile server answers");
        let (rgba, size) = decode_tile(&bytes).expect("the tile is a PNG");
        assert_eq!(size, [256, 256]);
        assert_eq!(rgba.len(), 256 * 256 * 4);
    }

    #[test]
    fn imagery_paints_in_the_given_dock_order() {
        let mut layers = Layers::default();
        for _ in 0..3 {
            layers
                .add_imagery_with(
                    "https://tiles.test/{z}/{x}/{y}.png",
                    fake() as Rc<dyn TileFetcher>,
                )
                .unwrap();
        }
        let ctx = egui::Context::default();
        let map = MapView::default();
        let rect = Rect::from_min_size(Pos2::ZERO, egui::vec2(800.0, 600.0));
        let mut painted = Vec::new();
        let mut output = ctx.run_pass(Default::default(), |ctx| {
            let painter = ctx.layer_painter(egui::LayerId::background());
            // Bottom first: the dock's [extra:2, extra:0, extra:1] top-to-bottom
            // reaches the compositor reversed.
            for index in [2, 0, 1] {
                if layers.paint_imagery(ctx, &painter, rect, &map, index) {
                    painted.push(index);
                }
            }
        });
        output.textures_delta.clear();
        assert_eq!(painted, vec![2, 0, 1]);
    }

    #[test]
    fn imagery_adjustment_changes_channels_but_not_alpha() {
        let identity = ImageryAdjustment::default();
        for value in [0u8, 1, 64, 128, 200, 255] {
            assert_eq!(identity.channel(value), value);
        }
        let brighter = ImageryAdjustment {
            brightness: 0.1,
            ..ImageryAdjustment::default()
        };
        assert!(brighter.channel(100) > 100);
        assert_eq!(brighter.channel(255), 255, "clamped");
        let darker = ImageryAdjustment {
            brightness: -0.5,
            ..ImageryAdjustment::default()
        };
        assert_eq!(darker.channel(10), 0, "clamped");

        let high_contrast = ImageryAdjustment {
            contrast: 1.5,
            ..ImageryAdjustment::default()
        };
        assert!(high_contrast.channel(64) < 64);
        assert!(high_contrast.channel(192) > 192);

        let gamma = ImageryAdjustment {
            gamma: 2.0,
            ..ImageryAdjustment::default()
        };
        assert!(gamma.channel(128) < 128);

        let mut rgba = vec![10, 20, 30, 40, 50, 60, 70, 80];
        brighter.adjust_rgba(&mut rgba);
        assert_eq!(rgba[3], 40, "alpha is untouched");
        assert_eq!(rgba[7], 80);
        assert_ne!(rgba[0], 10);
    }

    #[test]
    fn changing_the_adjustment_reuses_the_cached_tile() {
        let ctx = egui::Context::default();
        let fetcher = fake();
        let mut layer =
            ImageryLayer::new("test", "https://tiles.test/{z}/{x}/{y}.png", fetcher.clone());
        let map = MapView::default();
        let rect = Rect::from_min_size(Pos2::ZERO, egui::vec2(640.0, 480.0));
        let mut output = ctx.run_ui(Default::default(), |ui| {
            layer.paint(ui.ctx(), ui.painter(), rect, &map, 8);
        });
        output.textures_delta.clear();
        let calls = fetcher.calls.borrow().len();
        let key = *layer.tiles.keys().next().unwrap();
        assert_eq!(layer.tile_adjustment(key), Some(ImageryAdjustment::default()));
        layer.adjustment.brightness = 0.2;
        let mut output = ctx.run_ui(Default::default(), |ui| {
            layer.paint(ui.ctx(), ui.painter(), rect, &map, 8);
        });
        output.textures_delta.clear();
        assert_eq!(fetcher.calls.borrow().len(), calls, "no tile is refetched");
        assert_eq!(layer.tile_adjustment(key).unwrap().brightness, 0.2);
        layer.reset_adjustment();
        assert_eq!(layer.adjustment, ImageryAdjustment::default());
        assert_eq!(layer.opacity, 1.0);
    }

    #[test]
    fn the_offset_is_a_layer_setting_that_nudges_and_resets() {
        let mut layer =
            ImageryLayer::new("test", "https://tiles.test/{z}/{x}/{y}.png", fake());
        assert_eq!(layer.offset, ImageryOffset::default());
        layer.set_offset(1.5, -2.5);
        assert_eq!(layer.offset, ImageryOffset { east: 1.5, north: -2.5 });
        layer.nudge_offset(8.5, 12.5);
        assert_eq!(layer.offset, ImageryOffset { east: 10.0, north: 10.0 });
        assert_eq!(layer.offset.to_setting(), "10 10");
        assert_eq!(
            ImageryOffset::from_setting("10 10"),
            Some(ImageryOffset { east: 10.0, north: 10.0 })
        );
        assert_eq!(ImageryOffset::from_setting("not numbers"), None);
        layer.reset_offset();
        assert_eq!(layer.offset, ImageryOffset::default());
        assert!(layer.offset.is_zero());
    }

    #[test]
    fn a_tile_screen_rect_moves_by_exactly_the_offset() {
        let mut map = MapView::default();
        map.center_lat = 52.9;
        map.center_lon = 8.4;
        map.zoom = 256.0;
        let rect = Rect::from_min_size(Pos2::ZERO, egui::vec2(640.0, 480.0));
        let mut layer =
            ImageryLayer::new("test", "https://tiles.test/{z}/{x}/{y}.png", fake());
        let base = layer.tile_screen_rect(rect, &map, 1, 1, 1);
        layer.set_offset(100.0, -50.0);
        let moved = layer.tile_screen_rect(rect, &map, 1, 1, 1);

        let expected_x = (100.0 / crate::map::METRES_PER_DEGREE * map.zoom) as f32;
        let expected_y = (50.0 / crate::map::METRES_PER_DEGREE * map.zoom) as f32;
        // f32 screen coordinates lose a little precision far from the origin.
        assert!((moved.min.x - base.min.x - expected_x).abs() < 1e-2);
        assert!((moved.min.y - base.min.y - expected_y).abs() < 1e-2);
        assert!((moved.width() - base.width()).abs() < 1e-2);
        assert!((moved.height() - base.height()).abs() < 1e-2);
    }

    #[test]
    fn changing_the_offset_reuses_the_cached_tiles() {
        let ctx = egui::Context::default();
        let fetcher = fake();
        let mut layer =
            ImageryLayer::new("test", "https://tiles.test/{z}/{x}/{y}.png", fetcher.clone());
        let map = MapView::default();
        let rect = Rect::from_min_size(Pos2::ZERO, egui::vec2(640.0, 480.0));
        let mut output = ctx.run_ui(Default::default(), |ui| {
            layer.paint(ui.ctx(), ui.painter(), rect, &map, 8);
        });
        output.textures_delta.clear();
        let calls = fetcher.calls.borrow().len();
        let cached = layer.cached_tiles();
        assert!(cached > 0);

        layer.set_offset(75.0, -40.0);
        let mut output = ctx.run_ui(Default::default(), |ui| {
            layer.paint(ui.ctx(), ui.painter(), rect, &map, 8);
        });
        output.textures_delta.clear();
        assert_eq!(fetcher.calls.borrow().len(), calls, "no tile is refetched");
        assert_eq!(layer.cached_tiles(), cached, "the cache keys are unchanged");
    }

    #[test]
    fn dragging_the_imagery_moves_neither_the_map_nor_the_data() {
        let mut app = RosmApp::new(rosm_core::xml::parse_str(
            "<osm version='0.6'><node id='1' lat='52.9' lon='8.4'/></osm>",
        ));
        app.map.center_lat = 52.9;
        app.map.center_lon = 8.4;
        app.map.zoom = 500.0;
        app.layers
            .add_imagery_with(
                "https://tiles.test/{z}/{x}/{y}.png",
                Rc::new(FakeFetcher {
                    calls: RefCell::new(Vec::new()),
                    bytes: png(),
                }),
            )
            .unwrap();
        let rect = Rect::from_min_size(Pos2::ZERO, egui::vec2(640.0, 480.0));
        let (node_lat, node_lon) = {
            let node = app.data().node(1).unwrap();
            (node.lat, node.lon)
        };
        let before = app.map.screen_pos(rect, node_lat, node_lon);
        let center = (app.map.center_lat, app.map.center_lon, app.map.zoom);

        assert!(app.layers.drag_imagery_offset(&app.map, egui::vec2(12.0, -8.0)));

        assert_eq!(
            (app.map.center_lat, app.map.center_lon, app.map.zoom),
            center,
            "the map did not move"
        );
        let after = app.map.screen_pos(rect, node_lat, node_lon);
        assert_eq!(after, before, "the OSM data did not move");
        let offset = app.layers.topmost_imagery_mut().unwrap().offset;
        assert!(!offset.is_zero());

        app.layers.topmost_imagery_mut().unwrap().reset_offset();
        assert!(app.layers.topmost_imagery_mut().unwrap().offset.is_zero());
    }

    #[test]
    fn the_offset_drag_mode_moves_only_its_layer_and_esc_restores_it() {
        let mut app = RosmApp::new(rosm_core::xml::parse_str(
            "<osm version='0.6'><node id='1' lat='52.9' lon='8.4'/></osm>",
        ));
        app.map.center_lat = 52.9;
        app.map.center_lon = 8.4;
        app.map.zoom = 500.0;
        for _ in 0..2 {
            app.layers
                .add_imagery_with(
                    "https://tiles.test/{z}/{x}/{y}.png",
                    Rc::new(FakeFetcher {
                        calls: RefCell::new(Vec::new()),
                        bytes: png(),
                    }),
                )
                .unwrap();
        }
        if let Layer::Imagery(first) = &mut app.layers.items[0] {
            first.set_offset(3.0, -2.0);
        }
        let other_offset = match &app.layers.items[1] {
            Layer::Imagery(second) => second.offset,
            Layer::Gpx(_) => unreachable!(),
        };
        let rect = Rect::from_min_size(Pos2::ZERO, egui::vec2(640.0, 480.0));
        let node_before = app.map.screen_pos(rect, 52.9, 8.4);
        let center = (app.map.center_lat, app.map.center_lon, app.map.zoom);

        assert!(app.begin_imagery_adjust(Some(0)));
        assert!(app.layers.imagery_adjust.is_some());
        assert!(app.layers.imagery_offset_dialog);
        assert_eq!(app.layers.imagery_adjust.unwrap().start, crate::layers::ImageryOffset { east: 3.0, north: -2.0 });

        assert!(app.layers.drag_adjust_offset(&app.map, egui::vec2(12.0, -8.0)));
        let moved = match &app.layers.items[0] {
            Layer::Imagery(first) => first.offset,
            Layer::Gpx(_) => unreachable!(),
        };
        assert_ne!(moved, crate::layers::ImageryOffset { east: 3.0, north: -2.0 });
        // Only the target layer moved; the map, the data and the other layer
        // did not.
        match &app.layers.items[1] {
            Layer::Imagery(second) => assert_eq!(second.offset, other_offset),
            Layer::Gpx(_) => unreachable!(),
        }
        assert_eq!((app.map.center_lat, app.map.center_lon, app.map.zoom), center);
        assert_eq!(app.map.screen_pos(rect, 52.9, 8.4), node_before);

        // Esc restores the value the mode started with.
        app.run_command(
            crate::ui::shortcuts::Command::Escape,
            &egui::Context::default(),
        );
        assert!(app.layers.imagery_adjust.is_none());
        match &app.layers.items[0] {
            Layer::Imagery(first) => {
                assert_eq!(first.offset, crate::layers::ImageryOffset { east: 3.0, north: -2.0 })
            }
            Layer::Gpx(_) => unreachable!(),
        }

        // Enter (commit) keeps the dragged value.
        assert!(app.begin_imagery_adjust(Some(0)));
        assert!(app.layers.drag_adjust_offset(&app.map, egui::vec2(20.0, 10.0)));
        let dragged = match &app.layers.items[0] {
            Layer::Imagery(first) => first.offset,
            Layer::Gpx(_) => unreachable!(),
        };
        app.run_command(
            crate::ui::shortcuts::Command::Finish,
            &egui::Context::default(),
        );
        assert!(app.layers.imagery_adjust.is_none());
        match &app.layers.items[0] {
            Layer::Imagery(first) => assert_eq!(first.offset, dragged),
            Layer::Gpx(_) => unreachable!(),
        }
    }

    #[test]
    fn resetting_and_bookmarking_an_offset() {
        let mut app = RosmApp::new(crate::osm::DataSet::default());
        app.layers
            .add_imagery_with(
                "https://tiles.test/{z}/{x}/{y}.png",
                Rc::new(FakeFetcher {
                    calls: RefCell::new(Vec::new()),
                    bytes: png(),
                }),
            )
            .unwrap();
        if let Layer::Imagery(imagery) = &mut app.layers.items[0] {
            imagery.provider_id = "standard".to_owned();
            imagery.set_offset(8.0, -4.0);
        }
        app.begin_imagery_adjust(Some(0));
        app.save_imagery_offset_bookmark(Some(0));
        assert_eq!(
            app.layers.imagery_bookmarks.get("standard"),
            Some(&crate::layers::ImageryOffset { east: 8.0, north: -4.0 })
        );

        app.reset_imagery_offset(Some(0));
        match &app.layers.items[0] {
            Layer::Imagery(imagery) => assert!(imagery.offset.is_zero()),
            Layer::Gpx(_) => unreachable!(),
        }
        // Esc after a reset keeps zero instead of bringing the old value back.
        app.cancel_imagery_adjust();
        match &app.layers.items[0] {
            Layer::Imagery(imagery) => assert!(imagery.offset.is_zero()),
            Layer::Gpx(_) => unreachable!(),
        }

        // Apply puts the bookmark back, delete removes it.
        app.apply_imagery_offset_bookmark("standard");
        match &app.layers.items[0] {
            Layer::Imagery(imagery) => {
                assert_eq!(imagery.offset, crate::layers::ImageryOffset { east: 8.0, north: -4.0 })
            }
            Layer::Gpx(_) => unreachable!(),
        }
        app.delete_imagery_offset_bookmark("standard");
        assert!(app.layers.imagery_bookmarks.is_empty());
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
    fn saving_a_gpx_layer_writes_plain_and_gzipped_files() {
        let dir = std::env::temp_dir().join("rosm-gui-gpx-save");
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("track.gpx");
        std::fs::write(
            &source,
            "<gpx><trk><name>T</name><trkseg><trkpt lat='1' lon='2'><ele>3</ele></trkpt></trkseg></trk></gpx>",
        )
        .unwrap();
        let mut layers = Layers::default();
        let index = layers.import_gpx(&source).unwrap();
        for name in ["saved.gpx", "saved.gpx.gz"] {
            let path = dir.join(name);
            layers.save_gpx_layer_to(index, &path).unwrap();
            let reloaded = rosm_core::gpx::read_file(&path).unwrap();
            let Some(crate::layers::Layer::Gpx(original)) = layers.items.get(index) else {
                panic!("expected a GPX layer");
            };
            assert_eq!(reloaded, original.gpx, "{name}");
        }
        let gz = std::fs::read(dir.join("saved.gpx.gz")).unwrap();
        assert_eq!(
            rosm_core::formats::compression(&gz),
            rosm_core::formats::Compression::Gzip
        );
        assert!(layers.save_gpx_layer_to(9, &source).is_err());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_wms_template_fills_the_tile_bbox_and_size() {
        let layer = ImageryLayer::new(
            "wms",
            "https://wms.test/get?BBOX={bbox}&WIDTH={width}&HEIGHT={height}&SRS={proj}",
            fake(),
        );
        let url = layer.tile_url(1, 1, 1);
        assert!(url.contains("WIDTH=256&HEIGHT=256"), "{url}");
        assert!(url.contains("SRS=EPSG:3857"), "{url}");
        let bbox = url
            .split("BBOX=")
            .nth(1)
            .unwrap()
            .split('&')
            .next()
            .unwrap();
        let parts: Vec<f64> = bbox
            .split(',')
            .map(|part| part.parse().unwrap())
            .collect();
        assert!((parts[0] - 0.0).abs() < 1e-3, "{parts:?}");
        assert!((parts[1] + 20_037_508.342_789_244).abs() < 1e-3, "{parts:?}");
        assert!((parts[2] - 20_037_508.342_789_244).abs() < 1e-3, "{parts:?}");
        assert!((parts[3] - 0.0).abs() < 1e-3, "{parts:?}");
    }

    fn wms_layer(mut wms: crate::imagery::WmsSource) -> ImageryLayer {
        if wms.layers.is_empty() {
            wms.layers = "ortho".to_owned();
        }
        ImageryLayer::with_source("wms", ImagerySource::Wms(wms), fake())
    }

    fn bbox_of(url: &str) -> Vec<f64> {
        url.split("BBOX=")
            .nth(1)
            .unwrap()
            .split('&')
            .next()
            .unwrap()
            .split(',')
            .map(|part| part.parse().unwrap())
            .collect()
    }

    #[test]
    fn a_wms_source_builds_a_getmap_url_in_epsg_3857() {
        let layer = wms_layer(crate::imagery::WmsSource::new("https://wms.test/wms"));
        let url = layer.tile_url(1, 1, 1);
        assert!(url.starts_with("https://wms.test/wms?"), "{url}");
        assert!(url.contains("SERVICE=WMS"), "{url}");
        assert!(url.contains("REQUEST=GetMap"), "{url}");
        assert!(url.contains("VERSION=1.1.1"), "{url}");
        assert!(url.contains("LAYERS=ortho"), "{url}");
        assert!(url.contains("STYLES=&"), "{url}");
        assert!(url.contains("FORMAT=image%2Fpng") || url.contains("FORMAT=image/png"), "{url}");
        assert!(url.contains("TRANSPARENT=TRUE"), "{url}");
        assert!(url.contains("WIDTH=256&HEIGHT=256"), "{url}");
        assert!(url.contains("SRS=EPSG:3857"), "{url}");
        let bbox = bbox_of(&url);
        assert!((bbox[0] - 0.0).abs() < 1e-3, "{bbox:?}");
        assert!((bbox[1] + 20_037_508.342_789_244).abs() < 1e-3, "{bbox:?}");
        assert!((bbox[2] - 20_037_508.342_789_244).abs() < 1e-3, "{bbox:?}");
        assert!((bbox[3] - 0.0).abs() < 1e-3, "{bbox:?}");
    }

    #[test]
    fn a_wms_source_builds_a_getmap_url_in_epsg_4326() {
        let mut wms = crate::imagery::WmsSource::new("https://wms.test/wms");
        wms.crs = "EPSG:4326".to_owned();
        let layer = wms_layer(wms);
        let url = layer.tile_url(1, 1, 1);
        assert!(url.contains("SRS=EPSG:4326"), "{url}");
        let bbox = bbox_of(&url);
        assert!((bbox[0] - 0.0).abs() < 1e-6, "{bbox:?}");
        assert!((bbox[1] + 85.051_128_779_806_59).abs() < 1e-5, "{bbox:?}");
        assert!((bbox[2] - 180.0).abs() < 1e-6, "{bbox:?}");
        assert!((bbox[3] - 0.0).abs() < 1e-6, "{bbox:?}");
    }

    #[test]
    fn a_wms_source_honours_version_styles_format_and_transparency() {
        let mut wms = crate::imagery::WmsSource::new("https://wms.test/wms");
        wms.styles = "bright".to_owned();
        wms.format = "image/jpeg".to_owned();
        wms.version = "1.3.0".to_owned();
        wms.crs = "EPSG:4326".to_owned();
        wms.transparent = false;
        let url = wms_layer(wms).tile_url(1, 1, 1);
        assert!(url.contains("VERSION=1.3.0"), "{url}");
        assert!(url.contains("STYLES=bright"), "{url}");
        assert!(url.contains("FORMAT=image%2Fjpeg") || url.contains("FORMAT=image/jpeg"), "{url}");
        assert!(url.contains("TRANSPARENT=FALSE"), "{url}");
        assert!(url.contains("CRS=EPSG:4326"), "{url}");
        assert!(!url.contains("SRS="), "{url}");
        // WMS 1.3.0 puts latitude first for EPSG:4326.
        let bbox = bbox_of(&url);
        assert!((bbox[0] + 85.051_128_779_806_59).abs() < 1e-5, "{bbox:?}");
        assert!((bbox[1] - 0.0).abs() < 1e-6, "{bbox:?}");
        assert!((bbox[2] - 0.0).abs() < 1e-6, "{bbox:?}");
        assert!((bbox[3] - 180.0).abs() < 1e-6, "{bbox:?}");
    }

    #[test]
    fn a_wms_url_has_the_expected_bbox_for_a_known_tile() {
        let layer = wms_layer(crate::imagery::WmsSource::new("https://wms.test/wms"));
        let url = layer.tile_url(0, 0, 0);
        let bbox = bbox_of(&url);
        assert_eq!(bbox.len(), 4);
        assert!((bbox[0] + 20_037_508.342_789_244).abs() < 1e-3, "{bbox:?}");
        assert!((bbox[1] + 20_037_508.342_789_244).abs() < 1e-3, "{bbox:?}");
        assert!((bbox[2] - 20_037_508.342_789_244).abs() < 1e-3, "{bbox:?}");
        assert!((bbox[3] - 20_037_508.342_789_244).abs() < 1e-3, "{bbox:?}");
    }

    #[test]
    fn the_tile_fetcher_follows_redirects_and_caps_the_body() {
        let server = super::test_support::MockTileServer::start(super::test_support::solid_png(
            256,
            [0, 200, 0, 255],
        ));
        let ctx = egui::Context::default();
        let map = MapView::default();
        let rect = Rect::from_min_size(Pos2::ZERO, egui::vec2(640.0, 480.0));
        let mut redirected = ImageryLayer::new(
            "redirect",
            server.url("/redirect/{z}/{x}/{y}.png"),
            Rc::new(HttpTileFetcher),
        );
        let mut output = ctx.run_ui(Default::default(), |ui| {
            redirected.paint(ui.ctx(), ui.painter(), rect, &map, 4);
        });
        output.textures_delta.clear();
        assert_eq!(redirected.last_error, None);
        assert!(redirected.cached_tiles() > 0, "the redirect was followed");

        let mut huge = ImageryLayer::new(
            "huge",
            server.url("/huge/{z}/{x}/{y}.png"),
            Rc::new(HttpTileFetcher),
        );
        let mut output = ctx.run_ui(Default::default(), |ui| {
            huge.paint(ui.ctx(), ui.painter(), rect, &map, 4);
        });
        output.textures_delta.clear();
        let error = huge.last_error.as_deref().expect("the oversized body is refused");
        assert!(error.contains("larger than"), "{error}");
    }

    #[test]
    fn wms_fields_are_validated() {
        let mut wms = crate::imagery::WmsSource::new("file:///tmp/wms");
        assert!(wms.validate().is_err());
        wms.base_url = "https://wms.test/wms".to_owned();
        assert!(wms.validate().is_err(), "layers are required");
        wms.layers = "ortho".to_owned();
        assert!(wms.validate().is_ok());
        wms.crs = "EPSG:9999".to_owned();
        assert!(wms.validate().is_err());
    }

    #[test]
    fn only_josm_defaults_are_enabled_at_first_and_reset_restores_them() {
        const DEFAULTS_FIXTURE: &str = r#"{"type":"FeatureCollection","features":[
          {"type":"Feature","properties":{"id":"d1","name":"Default one","type":"tms","url":"https://d1.test/{z}/{x}/{y}.png","default":true}},
          {"type":"Feature","properties":{"id":"d2","name":"Default two","type":"tms","url":"https://d2.test/{z}/{x}/{y}.png","default":"true"}},
          {"type":"Feature","properties":{"id":"n1","name":"Normal one","type":"tms","url":"https://n1.test/{z}/{x}/{y}.png"}},
          {"type":"Feature","properties":{"id":"n2","name":"Normal two","type":"tms","url":"https://n2.test/{z}/{x}/{y}.png"}},
          {"type":"Feature","properties":{"id":"n3","name":"Normal three","type":"tms","url":"https://n3.test/{z}/{x}/{y}.png"}}
        ]}"#;
        let catalogue = crate::imagery_catalogue::Catalogue::from_body(
            DEFAULTS_FIXTURE,
            None,
            None,
            None,
        )
        .unwrap();
        let entries = &catalogue.entries;
        let mut layers = Layers::default();
        let enabled = |layers: &Layers| {
            entries
                .iter()
                .filter(|entry| layers.imagery_provider_enabled(&entry.name, entry.default))
                .count()
        };
        assert_eq!(enabled(&layers), 2, "only JOSM's defaults start enabled");

        // A user toggle of a non-default provider survives.
        layers.set_catalogue_imagery_enabled("Normal one", false, true);
        assert!(layers.imagery_provider_enabled("Normal one", false));
        assert_eq!(enabled(&layers), 3);

        // A user toggle of a default provider survives too.
        layers.set_catalogue_imagery_enabled("Default one", true, false);
        assert!(!layers.imagery_provider_enabled("Default one", true));
        assert_eq!(enabled(&layers), 2);

        // Reset goes back to JOSM's defaults.
        layers.reset_imagery_defaults(entries);
        assert_eq!(enabled(&layers), 2);
        assert!(layers.imagery_provider_enabled("Default two", true));
        assert!(!layers.imagery_provider_enabled("Normal one", false));

        // The built-in presets have no JOSM flag and stay enabled.
        assert!(layers.imagery_provider_enabled("OpenStreetMap Standard", true));
    }

    #[test]
    fn the_imagery_dialog_accepts_wms_templates_and_lists_presets() {
        let mut app = RosmApp::new(crate::osm::DataSet::default());
        assert!(app.layers.imagery_presets.len() >= 5);
        app.layers.imagery_kind = ImageryKind::Template;
        app.layers.imagery_url =
            "https://wms.test/get?BBOX={bbox}&WIDTH={width}&HEIGHT={height}".to_owned();
        app.add_imagery_layer();
        assert_eq!(app.layers.error, None);
        assert_eq!(app.layers.items.len(), 1);
        assert_eq!(app.layers.items[0].name(), "wms.test");
        assert!(matches!(
            &app.layers.items[0],
            Layer::Imagery(ImageryLayer {
                source: ImagerySource::Template { .. },
                ..
            })
        ));
    }

    #[test]
    fn the_imagery_dialog_builds_a_wms_source_from_its_fields() {
        let mut app = RosmApp::new(crate::osm::DataSet::default());
        app.layers.imagery_kind = ImageryKind::Wms;
        app.layers.imagery_url = "https://wms.test/wms".to_owned();
        app.layers.imagery_wms_layers = "ortho:photo".to_owned();
        app.layers.imagery_wms_styles = "bright".to_owned();
        app.layers.imagery_wms_format = "image/jpeg".to_owned();
        app.layers.imagery_wms_version = "1.3.0".to_owned();
        app.layers.imagery_wms_crs = "EPSG:4326".to_owned();
        app.layers.imagery_wms_transparent = false;
        assert!(app.layers.imagery_source_preview().is_ok());
        app.add_imagery_layer();
        assert_eq!(app.layers.error, None);
        let Some(Layer::Imagery(layer)) = app.layers.items.first() else {
            panic!("a WMS imagery layer was added");
        };
        assert_eq!(layer.kind_label(), "WMS");
        let ImagerySource::Wms(wms) = &layer.source else {
            panic!("the source is WMS");
        };
        assert_eq!(wms.layers, "ortho:photo");
        assert_eq!(wms.styles, "bright");
        assert_eq!(wms.format, "image/jpeg");
        assert_eq!(wms.version, "1.3.0");
        assert_eq!(wms.crs, "EPSG:4326");
        assert!(!wms.transparent);
        // The offset and opacity controls are source-independent layer state.
        let layer = app.layers.topmost_imagery_mut().unwrap();
        layer.opacity = 0.5;
        layer.set_offset(4.0, -2.0);
        assert_eq!(layer.opacity, 0.5);
        assert_eq!(layer.offset, ImageryOffset { east: 4.0, north: -2.0 });
    }

    #[test]
    fn the_imagery_dialog_rejects_a_kind_mismatch_and_bad_wms_fields() {
        let mut app = RosmApp::new(crate::osm::DataSet::default());
        app.layers.imagery_kind = ImageryKind::Template;
        app.layers.imagery_url = "https://tiles.test/{z}/{x}/{y}.png".to_owned();
        assert!(app.layers.imagery_source_preview().unwrap_err().contains("Slippy"));

        app.layers.imagery_kind = ImageryKind::Wms;
        app.layers.imagery_url = "https://wms.test/wms".to_owned();
        app.layers.imagery_wms_layers.clear();
        assert!(app.layers.imagery_source_preview().is_err());
        app.layers.imagery_wms_layers = "ortho".to_owned();
        app.layers.imagery_wms_crs = "EPSG:9999".to_owned();
        assert!(app.layers.imagery_source_preview().is_err());
    }

    #[test]
    fn a_preset_fills_the_dialog_for_its_kind() {
        let mut layers = Layers::default();
        let mut preset = layers.imagery_presets[0].clone();
        preset.url = "https://wms.test/wms?SERVICE=WMS&LAYERS=ortho&STYLES=default".to_owned();
        layers.apply_imagery_preset(&preset);
        assert_eq!(layers.imagery_kind, ImageryKind::Wms);
        assert_eq!(layers.imagery_url, "https://wms.test/wms");
        assert_eq!(layers.imagery_wms_layers, "ortho");
        assert_eq!(layers.imagery_wms_styles, "default");
        assert_eq!(layers.imagery_name, preset.name);

        preset.url = "https://tiles.test/{z}/{x}/{y}.png".to_owned();
        layers.apply_imagery_preset(&preset);
        assert_eq!(layers.imagery_kind, ImageryKind::Slippy);
        assert_eq!(layers.imagery_url, "https://tiles.test/{z}/{x}/{y}.png");
    }

    #[test]
    fn the_tile_cache_drops_the_oldest_entries_at_its_limit() {
        let ctx = egui::Context::default();
        let mut layer = ImageryLayer::new(
            "cache",
            "https://tiles.test/{z}/{x}/{y}.png",
            fake(),
        );
        layer.set_max_tiles(2);
        let map = MapView::default();
        let rect = Rect::from_min_size(Pos2::ZERO, egui::vec2(640.0, 480.0));
        let mut output = ctx.run_ui(Default::default(), |ui| {
            layer.paint(ui.ctx(), ui.painter(), rect, &map, 16);
        });
        output.textures_delta.clear();
        assert!(layer.cached_tiles() <= 2, "{}", layer.cached_tiles());
        assert_eq!(layer.cached_tiles(), 2);
    }

    #[test]
    fn the_disk_cache_is_installed_counted_and_cleared_through_the_layers() {
        let dir = std::env::temp_dir().join("rosm-layers-tile-cache-mgmt-test");
        let _ = std::fs::remove_dir_all(&dir);
        let mut layers = Layers::default();
        assert!(layers.tile_cache.is_none(), "no cache until one is configured");
        assert!(!layers.imagery_cache_dialog);
        assert!(!layers.imagery_cache_confirm_clear);

        layers.init_tile_cache(dir.join("cache"));
        let cache = layers.tile_cache.clone().expect("the cache is installed");
        cache
            .put(1, 2, 3, "https://a.test/{z}/{x}/{y}.png", &[1, 2, 3])
            .unwrap();
        layers.refresh_tile_cache_stats();
        assert_eq!(layers.tile_cache_stats.files, 1);
        assert_eq!(layers.tile_cache_stats.bytes, 3);

        layers.clear_tile_cache();
        assert_eq!(layers.tile_cache_stats, crate::tile_cache::TileCacheStats::default());
        assert!(
            layers
                .imagery_cache_message
                .as_deref()
                .unwrap()
                .contains("Cleared")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_installed_tile_cache_serves_repeated_layer_fetches_from_disk() {
        let dir = std::env::temp_dir().join("rosm-layers-tile-cache-fetch-test");
        let _ = std::fs::remove_dir_all(&dir);
        let server = super::test_support::MockTileServer::start(
            super::test_support::solid_png(2, [10, 20, 30, 255]),
        );
        let mut layers = Layers::default();
        layers.init_tile_cache(dir.join("cache"));
        let fetcher = layers.tile_fetcher();
        let url = server.url("/3/4/5.png");
        let first = fetcher.fetch_tile(&url, 3, 4, 5).expect("the mock server answers");
        assert!(!first.is_empty());
        let requests = server.request_headers().len();
        assert_eq!(requests, 1);
        assert_eq!(layers.tile_cache.as_ref().unwrap().stats().files, 1);

        let second = fetcher.fetch_tile(&url, 3, 4, 5).expect("the cache answers");
        assert_eq!(first, second);
        assert_eq!(server.request_headers().len(), requests, "no second request");

        layers.tile_cache.as_ref().unwrap().clear().unwrap();
        fetcher.fetch_tile(&url, 3, 4, 5).expect("it refetches");
        assert_eq!(server.request_headers().len(), requests + 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn providers_can_be_hidden_and_a_default_layer_added() {        let mut layers = Layers::default();
        let preset = layers.imagery_presets[0].clone();
        layers.set_imagery_enabled(&preset.name, false);
        assert!(
            !layers
                .visible_imagery_presets()
                .iter()
                .any(|candidate| candidate.name == preset.name)
        );
        layers.set_imagery_enabled(&preset.name, true);
        assert!(
            layers
                .visible_imagery_presets()
                .iter()
                .any(|candidate| candidate.name == preset.name)
        );
        layers.set_default_imagery(Some(&preset.url));
        assert_eq!(layers.add_default_imagery(), Some(0));
        assert_eq!(layers.add_default_imagery(), None, "not added twice");
        layers.clear_imagery_caches();
        assert_eq!(layers.cached_imagery_tiles(), 0);
    }

    fn sample_gpx() -> rosm_core::gpx::Gpx {
        use rosm_core::gpx::{Gpx, GpxPoint, GpxRoute, GpxTrack, GpxWaypoint};
        Gpx {
            tracks: vec![GpxTrack {
                name: Some("Morning ride".to_owned()),
                desc: None,
                tags: Vec::new(),
                segments: vec![vec![
                    GpxPoint { lat: 1.0, lon: 2.0, elevation: None, time: None },
                    GpxPoint { lat: 1.1, lon: 2.1, elevation: None, time: None },
                ]],
            }],
            routes: vec![GpxRoute {
                name: None,
                desc: None,
                tags: Vec::new(),
                points: vec![
                    GpxPoint { lat: 3.0, lon: 4.0, elevation: None, time: None },
                    GpxPoint { lat: 3.1, lon: 4.1, elevation: None, time: None },
                ],
            }],
            waypoints: vec![GpxWaypoint {
                lat: 5.0,
                lon: 6.0,
                name: Some("Spring".to_owned()),
                desc: None,
                time: None,
                tags: Vec::new(),
            }],
        }
    }

    #[test]
    fn gpx_conversion_honours_each_element_switch() {
        let gpx = sample_gpx();
        let (data, summary) = gpx_to_data(&gpx, GpxMergeOptions::default());
        assert_eq!(summary.nodes, 5);
        assert_eq!(summary.ways, 2);
        assert_eq!(data.way_ids().count(), 2);
        let track = data
            .way_ids()
            .filter_map(|id| data.way(id))
            .find(|way| way.tags.get("gpx:type") == Some("track"))
            .expect("track way");
        assert_eq!(track.tags.get("gpx:type"), Some("track"));
        assert_eq!(track.tags.get("name"), Some("Morning ride"));
        let waypoint = data
            .node_ids()
            .filter_map(|id| data.node(id))
            .find(|node| node.tags.get("name") == Some("Spring"));
        assert!(waypoint.is_some());
        let (only_nodes, summary) = gpx_to_data(
            &gpx,
            GpxMergeOptions {
                tracks: false,
                routes: false,
                waypoints: true,
            },
        );
        assert_eq!(summary.nodes, 1);
        assert_eq!(summary.ways, 0);
        assert_eq!(only_nodes.node_ids().count(), 1);
    }

    #[test]
    fn merging_a_gpx_layer_adds_unsaved_objects_and_removes_the_layer() {
        let mut app = RosmApp::new(crate::osm::DataSet::default());
        let index = app
            .layers
            .import_gpx(std::path::Path::new(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/fixtures/track.gpx"
            )))
            .unwrap();
        app.open_gpx_merge_dialog(index);
        assert!(app.layers.gpx_merge_dialog);
        let before = app.editor.data.node_ids().count();
        app.merge_gpx_layer().unwrap();
        assert!(app.editor.data.node_ids().count() > before);
        assert!(!app.layers.gpx_merge_dialog);
        assert!(app.layers.items.is_empty());
        assert!(app.dirty);
        assert!(app.shell.status.contains("Converted"));
        app.undo();
        assert_eq!(app.editor.data.node_ids().count(), before);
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
