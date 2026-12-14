//! The tile under a map position and the text of the tile-info overlay.
//!
//! The numbers use the standard Web Mercator slippy-map scheme: zoom `z` has
//! `2^z` tiles per side, tile `(0, 0)` is the north-west corner and `y` grows
//! southwards. [`crate::layers::tile_coords`] already projects a latitude and
//! longitude into that fractional grid; this module floors and clamps it to a
//! real tile.

use crate::imagery::TILE_SIZE;
use crate::layers::{ImageryLayer, Layers, tile_coords, tile_zoom};
use crate::map::MapView;
use egui::{Pos2, Rect};

/// One slippy-map tile.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TileId {
    pub z: u32,
    pub x: u32,
    pub y: u32,
}

impl TileId {
    pub fn new(z: u32, x: u32, y: u32) -> Self {
        Self { z, x, y }
    }

    /// `z/x/y`, the usual short form.
    pub fn key(self) -> String {
        format!("{}/{}/{}", self.z, self.x, self.y)
    }
}

/// The tile containing a position at zoom `z`, clamped to the tile grid so a
/// longitude of exactly 180 (or a pole) still names a real tile.
pub fn tile_at(lat: f64, lon: f64, z: u32) -> TileId {
    let n = 1u32 << z.min(31);
    let (x, y) = tile_coords(lat, lon, z);
    let last = i64::from(n) - 1;
    TileId {
        z,
        x: (x.floor() as i64).clamp(0, last) as u32,
        y: (y.floor() as i64).clamp(0, last) as u32,
    }
}

/// The lines of the tile-info overlay, top to bottom: the zoom and tile
/// numbers, the tile's pixel size, its filled-in URL and the attribution.
///
/// A pure function so the format is testable without a window; the canvas
/// draws exactly these lines in a corner frame.
pub fn tile_info_lines(layer: &ImageryLayer, tile: TileId, size: [usize; 2]) -> Vec<String> {
    let attribution = layer.attribution.trim();
    vec![
        format!("Zoom {} · tile {}/{}", tile.z, tile.x, tile.y),
        format!("{} × {} px", size[0], size[1]),
        layer.tile_url(tile.z, tile.x, tile.y),
        if attribution.is_empty() {
            "Attribution: (none)".to_owned()
        } else {
            format!("Attribution: {attribution}")
        },
    ]
}

/// The requested tile size, used before the tile has been decoded.
pub const DEFAULT_TILE_SIZE: [usize; 2] = [TILE_SIZE as usize, TILE_SIZE as usize];

/// The range of tiles a viewport shows at one zoom, inclusive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TileRange {
    pub z: u32,
    pub x0: u32,
    pub y0: u32,
    pub x1: u32,
    pub y1: u32,
}

impl TileRange {
    /// How many tiles the range covers.
    pub fn count(&self) -> u32 {
        (self.x1 - self.x0 + 1).saturating_mul(self.y1 - self.y0 + 1)
    }

    /// Whether one tile is inside the range.
    pub fn contains(&self, tile: TileId) -> bool {
        tile.z == self.z
            && (self.x0..=self.x1).contains(&tile.x)
            && (self.y0..=self.y1).contains(&tile.y)
    }
}

/// The tiles intersecting a viewport at zoom `z`, or `None` when the viewport
/// is empty or entirely outside the tile grid.
pub fn visible_tile_range(map: &MapView, rect: Rect, z: u32) -> Option<TileRange> {
    if rect.width() <= 0.0 || rect.height() <= 0.0 {
        return None;
    }
    let n = 1u32 << z.min(31);
    let (min_lat, min_lon) = map.lat_lon_at(rect, Pos2::new(rect.min.x, rect.max.y));
    let (max_lat, max_lon) = map.lat_lon_at(rect, Pos2::new(rect.max.x, rect.min.y));
    let (left, top) = tile_coords(max_lat, min_lon, z);
    let (right, bottom) = tile_coords(min_lat, max_lon, z);
    let x0 = left.floor().max(0.0) as u32;
    let y0 = top.floor().max(0.0) as u32;
    let x1 = (right.floor() as u32).min(n.saturating_sub(1));
    let y1 = (bottom.floor() as u32).min(n.saturating_sub(1));
    if x0 > x1 || y0 > y1 {
        return None;
    }
    Some(TileRange { z, x0, y0, x1, y1 })
}

/// The screen rectangle of every tile in the viewport at zoom `z`, with its
/// id. Only the visible range is walked, so a deep zoom stays cheap.
pub fn tile_grid(map: &MapView, rect: Rect, z: u32) -> Vec<(TileId, Rect)> {
    let Some(range) = visible_tile_range(map, rect, z) else {
        return Vec::new();
    };
    let mut tiles = Vec::with_capacity(range.count() as usize);
    for y in range.y0..=range.y1 {
        for x in range.x0..=range.x1 {
            let (min_lat, min_lon, max_lat, max_lon) = crate::layers::tile_bounds(x, y, z);
            let tile_rect = Rect::from_two_pos(
                map.screen_pos(rect, max_lat, min_lon),
                map.screen_pos(rect, min_lat, max_lon),
            );
            if tile_rect.intersects(rect) {
                tiles.push((TileId::new(z, x, y), tile_rect));
            }
        }
    }
    tiles
}

/// The status line under the tile grid: how many tiles the view shows.
pub fn tile_bounds_label(range: TileRange) -> String {
    let count = range.count();
    format!(
        "{count} tile{} at z{}",
        if count == 1 { "" } else { "s" },
        range.z
    )
}

/// The tile-bounds line for the current view, or `None` without a visible
/// imagery layer (the grid belongs to imagery only).
pub fn bounds_label_for(layers: &Layers, map: &MapView, rect: Rect) -> Option<String> {
    layers.topmost_imagery()?;
    let z = tile_zoom(map.zoom);
    visible_tile_range(map, rect, z).map(tile_bounds_label)
}

/// The overlay lines for the pointer, or `None` when there is nothing to
/// show: the pointer is off the map or no imagery layer is visible.
///
/// The caller owns the persisted toggle; this function is the part that
/// depends on the view and the layer stack, and is testable without a window.
pub fn hover_info(
    layers: &Layers,
    map: &MapView,
    rect: Rect,
    hover: Option<Pos2>,
) -> Option<Vec<String>> {
    let pos = hover.filter(|pos| rect.contains(*pos))?;
    let layer = layers.topmost_imagery()?;
    let z = tile_zoom(map.zoom);
    let (lat, lon) = map.lat_lon_at(rect, pos);
    let tile = tile_at(lat, lon, z);
    let size = layer
        .tile_size_of(tile.z, tile.x, tile.y)
        .unwrap_or(DEFAULT_TILE_SIZE);
    Some(tile_info_lines(layer, tile, size))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layers::Layers;
    use crate::map::MapView;
    use egui::{Pos2, Rect};
    use std::rc::Rc;

    struct NoFetch;

    impl crate::layers::TileFetcher for NoFetch {
        fn fetch(&self, _url: &str) -> Result<Vec<u8>, String> {
            Err("not fetched in this test".to_owned())
        }
    }

    fn layer() -> ImageryLayer {
        let mut layer = ImageryLayer::new(
            "Test tiles",
            "https://tiles.test/{z}/{x}/{y}.png",
            Rc::new(NoFetch),
        );
        layer.attribution = "© Test contributors".to_owned();
        layer
    }

    #[test]
    fn tile_numbers_follow_the_web_mercator_slippy_formula() {
        // Berlin at zoom 12: n = 4096, x = floor((13.4 + 180) / 360 * 4096),
        // y from the Mercator latitude.
        let tile = tile_at(52.5, 13.4, 12);
        assert_eq!(tile, TileId::new(12, 2200, 1343));
        // The equator and prime meridian sit on the centre boundary at z=1.
        assert_eq!(tile_at(0.0, 0.0, 1), TileId::new(1, 1, 1));
        // A northern latitude is a smaller row than the equator.
        assert!(tile_at(45.0, 0.0, 8).y < tile_at(0.0, 0.0, 8).y);
        // Longitude 180 and the poles stay inside the grid.
        let edge = tile_at(90.0, 180.0, 3);
        assert_eq!((edge.x, edge.y), (7, 0));
        assert_eq!(tile_at(-90.0, -180.0, 3), TileId::new(3, 0, 7));
    }

    #[test]
    fn the_overlay_text_names_zoom_tile_url_size_and_attribution() {
        let lines = tile_info_lines(&layer(), TileId::new(3, 4, 5), [256, 256]);
        assert_eq!(
            lines,
            vec![
                "Zoom 3 · tile 4/5".to_owned(),
                "256 × 256 px".to_owned(),
                "https://tiles.test/3/4/5.png".to_owned(),
                "Attribution: © Test contributors".to_owned(),
            ]
        );
    }

    #[test]
    fn a_tile_without_attribution_still_gets_a_line() {
        let mut layer = layer();
        layer.attribution.clear();
        let lines = tile_info_lines(&layer, TileId::new(0, 0, 0), DEFAULT_TILE_SIZE);
        assert_eq!(lines.last().unwrap(), "Attribution: (none)");
        assert_eq!(lines[1], "256 × 256 px");
    }

    #[test]
    fn the_visible_tile_range_and_grid_cover_a_small_viewport() {
        let mut map = MapView::default();
        map.zoom = 256.0;
        let rect = Rect::from_min_size(Pos2::ZERO, egui::vec2(320.0, 240.0));
        let z = tile_zoom(map.zoom);
        assert_eq!(z, 8);
        let range = visible_tile_range(&map, rect, z).expect("a viewport shows tiles");
        assert_eq!(
            (range.x0, range.y0, range.x1, range.y1),
            (127, 127, 128, 128)
        );
        assert_eq!(range.count(), 4);
        let grid = tile_grid(&map, rect, z);
        assert_eq!(grid.len(), 4);
        for (tile, tile_rect) in grid {
            assert!(range.contains(tile));
            assert!(tile_rect.intersects(rect));
        }
        // An empty viewport has no tiles.
        assert_eq!(
            visible_tile_range(&map, Rect::from_min_size(Pos2::ZERO, egui::vec2(0.0, 0.0)), z),
            None
        );
    }

    #[test]
    fn the_tile_grid_is_in_points_while_the_info_names_the_source_pixels() {
        // The grid rect is map geometry in egui points: the Mercator world is
        // 360 degrees wide, so at 256 points per degree one z8 tile is 360
        // points, rasterised over 720 device pixels at 2x. The info line keeps
        // naming the 256x256 source image, not the scaled rectangle.
        let mut map = MapView::default();
        map.zoom = 256.0;
        let rect = Rect::from_min_size(Pos2::ZERO, egui::vec2(320.0, 240.0));
        let z = tile_zoom(map.zoom);
        let grid = tile_grid(&map, rect, z);
        assert!(!grid.is_empty());
        for (tile, tile_rect) in grid {
            assert!(
                (tile_rect.width() - 360.0).abs() < 0.5
                    && (tile_rect.height() - 360.0).abs() < 0.5,
                "{tile_rect:?}"
            );
            let lines = tile_info_lines(&layer(), tile, DEFAULT_TILE_SIZE);
            assert_eq!(lines[1], "256 × 256 px");
        }
    }

    #[test]
    fn the_tile_bounds_label_names_the_count_and_zoom() {
        let range = TileRange { z: 8, x0: 127, y0: 127, x1: 128, y1: 128 };
        assert_eq!(tile_bounds_label(range), "4 tiles at z8");
        let one = TileRange { z: 3, x0: 1, y0: 2, x1: 1, y1: 2 };
        assert_eq!(tile_bounds_label(one), "1 tile at z3");
    }

    #[test]
    fn tile_bounds_are_off_by_default_and_need_imagery() {
        let layers = Layers::default();
        assert!(!layers.tile_bounds_visible);
        let map = MapView::default();
        let rect = Rect::from_min_size(Pos2::ZERO, egui::vec2(320.0, 240.0));
        assert_eq!(bounds_label_for(&layers, &map, rect), None);

        let mut layers = Layers::default();
        layers
            .add_imagery_with("https://tiles.test/{z}/{x}/{y}.png", Rc::new(NoFetch))
            .unwrap();
        let mut map = MapView::default();
        map.zoom = 256.0;
        assert_eq!(
            bounds_label_for(&layers, &map, rect).as_deref(),
            Some("4 tiles at z8")
        );
        if let crate::layers::Layer::Imagery(imagery) = &mut layers.items[0] {
            imagery.visible = false;
        }
        assert_eq!(bounds_label_for(&layers, &map, rect), None);
    }

    #[test]
    fn hover_info_needs_imagery_and_a_pointer_on_the_map() {        let map = MapView::default();
        let rect = Rect::from_min_size(Pos2::ZERO, egui::vec2(640.0, 480.0));
        let inside = Some(Pos2::new(100.0, 100.0));
        let mut layers = Layers::default();
        assert_eq!(hover_info(&layers, &map, rect, inside), None, "no imagery");
        layers
            .add_imagery_with("https://tiles.test/{z}/{x}/{y}.png", Rc::new(NoFetch))
            .unwrap();
        assert!(hover_info(&layers, &map, rect, inside).is_some());
        assert_eq!(hover_info(&layers, &map, rect, None), None);
        assert_eq!(
            hover_info(&layers, &map, rect, Some(Pos2::new(-1.0, 10.0))),
            None,
            "the pointer is off the map"
        );
        if let crate::layers::Layer::Imagery(imagery) = &mut layers.items[0] {
            imagery.visible = false;
        }
        assert_eq!(hover_info(&layers, &map, rect, inside), None, "hidden imagery");
    }
}
