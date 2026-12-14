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
    fn hover_info_needs_imagery_and_a_pointer_on_the_map() {
        let map = MapView::default();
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
