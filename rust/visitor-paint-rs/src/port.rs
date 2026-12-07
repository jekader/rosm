//! The Rust port of `src/org/openstreetmap/josm/data/osm/visitor/paint/`.
//!
//! Two exports: `TileZXY.xToLon` and `TileZXY.yToLat`, the slippy-map tile math used by the
//! imagery layers.

#![forbid(unsafe_code)]

/// Port of `xToLon` (`src/org/openstreetmap/josm/data/osm/visitor/paint/TileZXY.java:124`).
pub fn x_to_lon(x: i64, zoom: i64) -> Result<f64, String> {
    Ok((x as f64 / 2f64.powf(zoom as f64)) * 360.0 - 180.0)
}

/// Port of `yToLat` (`src/org/openstreetmap/josm/data/osm/visitor/paint/TileZXY.java:134`).
pub fn y_to_lat(y: i64, zoom: i64) -> Result<f64, String> {
    let t = std::f64::consts::PI - (2.0 * std::f64::consts::PI * y as f64) / 2f64.powf(zoom as f64);
    Ok(180.0 / std::f64::consts::PI * ((t.exp() - (-t).exp()) / 2.0).atan())
}
