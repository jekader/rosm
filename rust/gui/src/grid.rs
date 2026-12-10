//! The projected (engineering) grid's line maths.
//!
//! JOSM's `MapGridPaintable` draws two grids: a latitude/longitude grid and a
//! projected grid of constant east/north coordinates, optionally rotated.
//! ROSM keeps the projection in [`crate::map::Projection`] (degrees on the
//! plane), so the grid spacing is given in metres and converted at the grid
//! origin. This module is pure maths and is unit-tested without a map view.

/// A rectangle of the projected plane (x = east, y = north).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ProjectedBounds {
    pub min_x: f64,
    pub min_y: f64,
    pub max_x: f64,
    pub max_y: f64,
}

/// One grid line, still in projected coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GridLine {
    pub start: (f64, f64),
    pub end: (f64, f64),
    /// True for a line of constant east (before rotation); the UI uses it to
    /// draw east and north lines in their own colours.
    pub constant_east: bool,
}

/// Hard cap so a tiny spacing or a huge viewport cannot build millions of
/// lines in one frame.
pub const MAX_LINES: i64 = 4000;

/// The metres-to-projected-units factors at a latitude, for one projection.
///
/// In spherical Mercator the plane is conformal, so both axes share
/// `1 / (R · cos(lat))`; WGS84 uses the standard degree lengths instead.
pub fn units_per_metre(projection: crate::map::Projection, lat: f64) -> (f64, f64) {
    const DEGREE_METRES: f64 = 111_320.0;
    match projection {
        crate::map::Projection::Mercator => {
            let scale = 1.0 / (DEGREE_METRES * lat.to_radians().cos().max(0.01));
            (scale, scale)
        }
        crate::map::Projection::Wgs84 => (
            1.0 / (DEGREE_METRES * lat.to_radians().cos().max(0.01)),
            1.0 / 110_574.0,
        ),
    }
}

/// The lines of a (possibly rotated) projected grid which cross `area`.
///
/// `spacing_x`/`spacing_y` are in projected units; `rotation` is in degrees,
/// counter-clockwise, and the grid origin is a point on the unrotated plane.
pub fn projected_lines(
    area: ProjectedBounds,
    spacing_x: f64,
    spacing_y: f64,
    rotation: f64,
    origin: (f64, f64),
) -> Vec<GridLine> {
    let mut lines = Vec::new();
    if !(spacing_x.is_finite() && spacing_x > 0.0)
        || !(spacing_y.is_finite() && spacing_y > 0.0)
        || !rotation.is_finite()
        || !origin.0.is_finite()
        || !origin.1.is_finite()
        || !area.min_x.is_finite()
        || !area.min_y.is_finite()
        || !area.max_x.is_finite()
        || !area.max_y.is_finite()
    {
        return lines;
    }
    let (sin, cos) = rotation.to_radians().sin_cos();
    let corners = [
        (area.min_x, area.min_y),
        (area.max_x, area.min_y),
        (area.max_x, area.max_y),
        (area.min_x, area.max_y),
    ];
    let mut u_min = f64::INFINITY;
    let mut u_max = f64::NEG_INFINITY;
    let mut v_min = f64::INFINITY;
    let mut v_max = f64::NEG_INFINITY;
    for (x, y) in corners {
        let dx = x - origin.0;
        let dy = y - origin.1;
        let u = cos * dx + sin * dy;
        let v = -sin * dx + cos * dy;
        u_min = u_min.min(u);
        u_max = u_max.max(u);
        v_min = v_min.min(v);
        v_max = v_max.max(v);
    }
    let k_u_min = (u_min / spacing_x).ceil() as i64;
    let k_u_max = (u_max / spacing_x).floor() as i64;
    let k_v_min = (v_min / spacing_y).ceil() as i64;
    let k_v_max = (v_max / spacing_y).floor() as i64;
    if k_u_max - k_u_min > MAX_LINES || k_v_max - k_v_min > MAX_LINES {
        return lines;
    }
    let to_plane = |u: f64, v: f64| {
        (
            origin.0 + cos * u - sin * v,
            origin.1 + sin * u + cos * v,
        )
    };
    for k in k_u_min..=k_u_max {
        let u = k as f64 * spacing_x;
        lines.push(GridLine {
            start: to_plane(u, v_min),
            end: to_plane(u, v_max),
            constant_east: true,
        });
    }
    for k in k_v_min..=k_v_max {
        let v = k as f64 * spacing_y;
        lines.push(GridLine {
            start: to_plane(u_min, v),
            end: to_plane(u_max, v),
            constant_east: false,
        });
    }
    lines
}

/// Multiplies the spacing by 10 until the screen gap is readable.
pub fn thinning_factor(minimum_screen_spacing: f64, minimum_pixels: f64) -> f64 {
    let minimum_screen_spacing = minimum_screen_spacing.max(1e-12);
    let minimum_pixels = minimum_pixels.max(1.0);
    let mut factor = 1.0;
    while minimum_screen_spacing * factor < minimum_pixels && factor < 1e15 {
        factor *= 10.0;
    }
    factor
}

/// JOSM's `AlignGridRotationAction.rotationOf`: the rotation in [0, 90) that
/// makes a grid line parallel to the direction `from` → `to`.
pub fn rotation_of(from: (f64, f64), to: (f64, f64)) -> f64 {
    let mut angle = (to.1 - from.1).atan2(to.0 - from.0).to_degrees() % 90.0;
    if angle < 0.0 {
        angle += 90.0;
    }
    if angle >= 90.0 - 1e-9 {
        0.0
    } else {
        angle
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn area() -> ProjectedBounds {
        ProjectedBounds {
            min_x: 0.0,
            min_y: 0.0,
            max_x: 10.0,
            max_y: 10.0,
        }
    }

    #[test]
    fn an_unrotated_grid_makes_axis_parallel_lines() {
        let lines = projected_lines(area(), 2.0, 2.0, 0.0, (0.0, 0.0));
        // Six constant-east lines (x = 0,2,..,10) plus six constant-north.
        assert_eq!(lines.len(), 12);
        for line in &lines {
            if line.constant_east {
                assert!((line.start.0 - line.end.0).abs() < 1e-9);
            } else {
                assert!((line.start.1 - line.end.1).abs() < 1e-9);
            }
        }
    }

    #[test]
    fn rotating_45_degrees_tilts_the_lines() {
        let lines = projected_lines(area(), 2.0, 2.0, 45.0, (0.0, 0.0));
        assert!(!lines.is_empty());
        for line in &lines {
            let dx = line.end.0 - line.start.0;
            let dy = line.end.1 - line.start.1;
            if line.constant_east {
                // Rotated east lines run at 45 degrees (equal parts x and y).
                assert!((dx.abs() - dy.abs()).abs() < 1e-9, "{dx} {dy}");
            } else {
                assert!((dx.abs() - dy.abs()).abs() < 1e-9, "{dx} {dy}");
            }
        }
    }

    #[test]
    fn a_tiny_spacing_is_capped_instead_of_hanging() {
        let lines = projected_lines(area(), 1e-9, 1e-9, 0.0, (0.0, 0.0));
        assert!(lines.is_empty());
    }

    #[test]
    fn a_non_finite_spacing_makes_no_lines() {
        use crate::ui::GridSettings;
        let mut settings = GridSettings::default();
        settings.set_spacing(f64::NAN);
        assert_eq!(settings.spacing_deg, 0.01, "NaN must not replace the spacing");
        settings.set_spacing_m(f64::INFINITY);
        assert_eq!(settings.spacing_m, 100.0);
        settings.spacing_deg = f64::NAN;
        assert!(!settings.is_renderable());
        settings.spacing_deg = 0.0;
        assert!(!settings.is_renderable());
        settings.spacing_deg = 0.01;
        settings.engineering = true;
        settings.spacing_m = f64::NAN;
        assert!(!settings.is_renderable());

        assert!(projected_lines(area(), f64::NAN, 2.0, 0.0, (0.0, 0.0)).is_empty());
        assert!(projected_lines(area(), 0.0, 2.0, 0.0, (0.0, 0.0)).is_empty());
        assert!(projected_lines(area(), 2.0, 2.0, f64::NAN, (0.0, 0.0)).is_empty());
        assert!(projected_lines(area(), 2.0, 2.0, 0.0, (f64::NAN, 0.0)).is_empty());
    }

    #[test]
    fn thinning_keeps_lines_readable() {
        assert_eq!(thinning_factor(100.0, 20.0), 1.0);
        assert_eq!(thinning_factor(2.0, 20.0), 10.0);
        assert_eq!(thinning_factor(0.02, 20.0), 1000.0);
    }

    #[test]
    fn rotation_matches_josms_alignment_action() {
        assert_eq!(rotation_of((0.0, 0.0), (1.0, 0.0)), 0.0);
        assert!((rotation_of((0.0, 0.0), (1.0, 1.0)) - 45.0).abs() < 1e-9);
        assert!((rotation_of((0.0, 0.0), (0.0, 1.0)) - 0.0).abs() < 1e-9);
        // 100 degrees reduces to 10.
        let (sin, cos) = 100f64.to_radians().sin_cos();
        assert!((rotation_of((0.0, 0.0), (cos, sin)) - 10.0).abs() < 1e-9);
        // A negative direction maps into [0, 90).
        assert!((rotation_of((0.0, 0.0), (1.0, -1.0)) - 45.0).abs() < 1e-9);
    }

    #[test]
    fn metre_scale_depends_on_the_projection() {
        let (mx, my) = units_per_metre(crate::map::Projection::Mercator, 52.9);
        assert!((mx - my).abs() < 1e-12);
        assert!((mx * 111_320.0 * 52.9f64.to_radians().cos() - 1.0).abs() < 1e-9);
        let (wx, wy) = units_per_metre(crate::map::Projection::Wgs84, 52.9);
        assert!((wx * 111_320.0 * 52.9f64.to_radians().cos() - 1.0).abs() < 1e-9);
        assert!((wy * 110_574.0 - 1.0).abs() < 1e-9);
    }
}
