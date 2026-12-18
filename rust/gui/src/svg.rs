//! A small SVG reader for MapCSS `icon-image`, `repeat-image` and pattern
//! fills.
//!
//! The bundled JOSM icons are plain SVG 1.1 drawings: paths, basic shapes,
//! groups, transforms, solid colours and gradients. Pulling in a full SVG
//! engine (resvg/usvg) would add a large dependency chain for that subset, so
//! this module parses the document itself, flattens curves and arcs, and
//! produces a triangle mesh, stroked paths and text runs. `<use>` references,
//! `<text>`/`<tspan>`, `clipPath`s and Gaussian-blur filters are handled;
//! masks, embedded images, pattern fills and markers are ignored. An icon that
//! cannot be read falls back to the category marker in [`crate::map`].

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use egui::{Align2, Color32, FontId, Mesh, Painter, Pos2, Rect, Shape, Stroke, Vec2};

use crate::mappaint::parse_color;

/// Icons are rasterised into a square canvas of this many SVG units, then
/// scaled to the requested screen size when painted.
pub const CANVAS: f32 = 32.0;

#[derive(Clone, Debug)]
pub struct IconStroke {
    pub points: Vec<Pos2>,
    pub closed: bool,
    pub color: Color32,
    pub width: f32,
    /// `stroke-dasharray`, in the icon's 32 unit canvas. `None` is a solid line.
    pub dash: Option<Vec<f32>>,
}

/// One `<text>`/`<tspan>` run, kept separate because egui renders fonts itself.
#[derive(Clone, Debug)]
pub struct IconText {
    pub text: String,
    pub position: Pos2,
    pub size: f32,
    pub color: Color32,
    pub anchor: Align2,
}

/// A parsed icon in a 32 by 32 coordinate box.
#[derive(Clone, Debug, Default)]
pub struct IconShape {
    pub mesh: Mesh,
    pub strokes: Vec<IconStroke>,
    pub texts: Vec<IconText>,
    /// The SVG's declared size in points, used to space `repeat-image` tiles.
    pub natural_width: f32,
    pub natural_height: f32,
}

impl IconShape {
    pub fn is_empty(&self) -> bool {
        self.mesh.is_empty() && self.strokes.is_empty() && self.texts.is_empty()
    }
}

/// A 2D affine transform in SVG's `a b c d e f` order.
#[derive(Clone, Copy, Debug)]
struct Transform {
    a: f32,
    b: f32,
    c: f32,
    d: f32,
    e: f32,
    f: f32,
}

impl Default for Transform {
    fn default() -> Self {
        Self {
            a: 1.0,
            b: 0.0,
            c: 0.0,
            d: 1.0,
            e: 0.0,
            f: 0.0,
        }
    }
}

impl Transform {
    fn apply(&self, point: Pos2) -> Pos2 {
        Pos2::new(
            self.a * point.x + self.c * point.y + self.e,
            self.b * point.x + self.d * point.y + self.f,
        )
    }

    /// `self` after `inner`: the result applies `inner` first.
    fn then(self, inner: Transform) -> Transform {
        Transform {
            a: self.a * inner.a + self.c * inner.b,
            b: self.b * inner.a + self.d * inner.b,
            c: self.a * inner.c + self.c * inner.d,
            d: self.b * inner.c + self.d * inner.d,
            e: self.a * inner.e + self.c * inner.f + self.e,
            f: self.b * inner.e + self.d * inner.f + self.f,
        }
    }

    fn scale(x: f32, y: f32) -> Self {
        Self {
            a: x,
            d: y,
            ..Self::default()
        }
    }

    fn translate(x: f32, y: f32) -> Self {
        Self {
            e: x,
            f: y,
            ..Self::default()
        }
    }

    /// The inverse transform, or `None` when the matrix is degenerate.
    fn invert(self) -> Option<Transform> {
        let det = self.a * self.d - self.b * self.c;
        if det.abs() < 1e-9 {
            return None;
        }
        let a = self.d / det;
        let b = -self.b / det;
        let c = -self.c / det;
        let d = self.a / det;
        Some(Transform {
            a,
            b,
            c,
            d,
            e: -(a * self.e + c * self.f),
            f: -(b * self.e + d * self.f),
        })
    }
}

/// Inherited paint state of a group or element.
#[derive(Clone, Debug)]
struct Paint {
    fill: Option<Color32>,
    stroke: Option<Color32>,
    stroke_width: f32,
    fill_even_odd: bool,
    opacity: f32,
    fill_opacity: f32,
    stroke_opacity: f32,
    /// `stroke-dasharray` lengths, already normalised (an odd list repeated).
    dash: Option<Vec<f32>>,
    /// A `url(#id)` gradient painting the fill; `fill` stays as its fallback.
    fill_gradient: Option<String>,
    /// A `url(#id)` gradient painting the stroke; `stroke` stays as its
    /// fallback.
    stroke_gradient: Option<String>,
}

impl Default for Paint {
    fn default() -> Self {
        Self {
            fill: Some(Color32::BLACK),
            stroke: None,
            stroke_width: 1.0,
            fill_even_odd: false,
            opacity: 1.0,
            fill_opacity: 1.0,
            stroke_opacity: 1.0,
            dash: None,
            fill_gradient: None,
            stroke_gradient: None,
        }
    }
}

impl Paint {
    fn fill_color(&self) -> Option<Color32> {
        self.fill.map(|color| {
            with_alpha(
                color,
                f32::from(color.a()) / 255.0 * self.fill_opacity * self.opacity,
            )
        })
    }

    fn stroke_color(&self) -> Option<Color32> {
        self.stroke.map(|color| {
            with_alpha(
                color,
                f32::from(color.a()) / 255.0 * self.stroke_opacity * self.opacity,
            )
        })
    }
}

fn with_alpha(color: Color32, opacity: f32) -> Color32 {
    let alpha = (f32::from(color.a()) * opacity.clamp(0.0, 1.0)) as u8;
    Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), alpha)
}

/// One flattened subpath.
#[derive(Clone, Debug, Default)]
struct SubPath {
    points: Vec<Pos2>,
    closed: bool,
}

// The sorted `(name, bytes)` table build.rs generates from resources/images.
include!(concat!(env!("OUT_DIR"), "/image_assets.rs"));

/// A style image name with the quotes and surrounding space a MapCSS value or
/// a JOSM XML attribute may carry.
fn style_name(name: &str) -> &str {
    name.trim().trim_matches(['"', '\''])
}

/// The embedded name for a style reference: the exact relative name, the part
/// after an `images/` component (a style may write `images/foo.svg` or an
/// absolute path into the resources tree), or the basename as a last resort.
fn embedded_name(name: &str) -> Option<&'static str> {
    let name = style_name(name).replace('\\', "/");
    if name.is_empty() {
        return None;
    }
    if let Some(hit) = embedded_exact(&name) {
        return Some(hit);
    }
    if let Some(index) = name.rfind("images/") {
        if let Some(hit) = embedded_exact(&name[index + "images/".len()..]) {
            return Some(hit);
        }
    }
    let basename = name.rsplit('/').next().unwrap_or(&name);
    if basename != name {
        return embedded_exact(basename);
    }
    None
}

/// The table's canonical key for `name`, found by binary search.
fn embedded_exact(name: &str) -> Option<&'static str> {
    EMBEDDED_IMAGES
        .binary_search_by(|(key, _)| (*key).cmp(name))
        .ok()
        .map(|index| EMBEDDED_IMAGES[index].0)
}

/// The embedded bytes for a style reference, if the table has them.
pub fn embedded_bytes(name: &str) -> Option<&'static [u8]> {
    let name = embedded_name(name)?;
    EMBEDDED_IMAGES
        .binary_search_by(|(key, _)| (*key).cmp(name))
        .ok()
        .map(|index| EMBEDDED_IMAGES[index].1)
}

/// The external directories searched for a style image, highest priority
/// first. `ROSM_STYLE_IMAGES` is the documented override and, when set, the
/// only external root: an explicit override must not silently fall back to the
/// working tree. Without it the old working-tree roots are searched.
///
/// Precedence overall: an absolute path named by the style, then these roots,
/// then the embedded table.
fn external_roots() -> Vec<PathBuf> {
    if let Ok(dir) = std::env::var("ROSM_STYLE_IMAGES")
        && !dir.trim().is_empty()
    {
        return vec![PathBuf::from(dir)];
    }
    vec![
        Path::new(env!("CARGO_MANIFEST_DIR")).join("resources/images"),
        PathBuf::from("resources/images"),
        PathBuf::from("."),
    ]
}

/// The external style-image directory this run can see, for the startup
/// banner: `ROSM_STYLE_IMAGES` when set, otherwise the working tree's
/// resources directory when it exists.
pub fn external_root() -> Option<PathBuf> {
    let root = if let Some(first) = external_roots().first()
        && std::env::var("ROSM_STYLE_IMAGES").is_ok_and(|dir| !dir.trim().is_empty())
    {
        Some(first.clone())
    } else {
        external_roots()
            .into_iter()
            .find(|root| root.join("cursor/normal.svg").is_file())
    };
    // The repository root is spelled with `..` from the crate directory; show
    // the resolved path in the banner when it exists.
    root.map(|root| std::fs::canonicalize(&root).unwrap_or(root))
}

/// Resolves an `icon-image` name to a file on disk. Absolute paths win, then
/// `ROSM_STYLE_IMAGES`, then the old working-tree roots. An embedded copy is
/// the fallback, so `None` here does not mean the icon is unavailable: see
/// [`embedded_bytes`].
pub fn icon_path(name: &str) -> Option<PathBuf> {
    let name = style_name(name);
    if name.is_empty() {
        return None;
    }
    let direct = Path::new(name);
    if direct.is_absolute() && direct.is_file() {
        return Some(direct.to_path_buf());
    }
    for root in external_roots() {
        let candidate = root.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// Where a style image resolves, for the startup banner's self-test.
///
/// `Ok` names the source (`file:<path>` or `embedded:<name>`); `Err` lists the
/// places that were tried. Resolution only: nothing is parsed here, so the
/// banner does not force the lazy SVG parse.
pub fn describe(name: &str) -> Result<String, String> {
    if let Some(path) = icon_path(name) {
        return Ok(format!("file:{}", path.display()));
    }
    if let Some(embedded) = embedded_name(name) {
        return Ok(format!("embedded:{embedded}"));
    }
    let mut tried: Vec<String> = external_roots()
        .iter()
        .map(|root| root.join(style_name(name)).display().to_string())
        .collect();
    tried.push(format!(
        "embedded table ({EMBEDDED_IMAGE_COUNT} entries)"
    ));
    Err(tried.join(", "))
}

/// Loads and caches an icon by its style reference.
///
/// An external file wins when one is present (an absolute style path,
/// `ROSM_STYLE_IMAGES`, or the old working-tree roots); otherwise the image
/// embedded at build time is parsed. A failed load is cached too, so a missing
/// icon is logged once and does not hit the lookup every frame.
pub fn load(name: &str) -> Option<Rc<IconShape>> {
    thread_local! {
        static CACHE: RefCell<HashMap<String, Option<Rc<IconShape>>>> =
            RefCell::new(HashMap::new());
    }
    let name = style_name(name);
    if name.is_empty() {
        return None;
    }
    let external = icon_path(name);
    let embedded = if external.is_none() {
        embedded_name(name)
    } else {
        None
    };
    let key = match (&external, embedded) {
        (Some(path), _) => format!("file:{}", path.display()),
        (None, Some(embedded)) => format!("embedded:{embedded}"),
        (None, None) => format!("missing:{name}"),
    };
    CACHE.with(|cache| {
        if let Some(hit) = cache.borrow().get(&key) {
            return hit.clone();
        }
        let shape = match (&external, embedded) {
            (Some(path), _) => std::fs::read_to_string(path).ok().and_then(|text| parse(&text)),
            (None, Some(embedded)) => embedded_bytes(embedded)
                .and_then(|bytes| std::str::from_utf8(bytes).ok())
                .and_then(parse),
            (None, None) => {
                // Once: the None result below is cached under the same key.
                eprintln!(
                    "svg: no style image for {name:?} (embedded table has {EMBEDDED_IMAGE_COUNT} entries and no external file exists)"
                );
                None
            }
        }
        .map(Rc::new)
        .filter(|shape| !shape.is_empty());
        cache.borrow_mut().insert(key, shape.clone());
        shape
    })
}

/// Draws a cached icon centred at `center`, `size` points tall.
pub fn paint(painter: &Painter, shape: &IconShape, center: Pos2, size: f32, opacity: f32) {
    paint_sized(painter, shape, center, size, size, opacity);
}

/// Draws a cached icon rotated `degrees` clockwise around `center`.
pub fn paint_rotated(
    painter: &Painter,
    shape: &IconShape,
    center: Pos2,
    size: f32,
    opacity: f32,
    degrees: f32,
) {
    paint_impl(painter, shape, center, size, size, opacity, degrees);
}

/// Draws a cached icon at an explicit width and height, used for the patterns
/// tiled by `repeat-image`.
pub fn paint_sized(
    painter: &Painter,
    shape: &IconShape,
    center: Pos2,
    width: f32,
    height: f32,
    opacity: f32,
) {
    paint_impl(painter, shape, center, width, height, opacity, 0.0);
}

/// The shared painter: scales the 32-unit icon to `width` x `height`, rotates
/// it clockwise by `degrees` around `center`, then draws mesh, strokes and text.
fn paint_impl(
    painter: &Painter,
    shape: &IconShape,
    center: Pos2,
    width: f32,
    height: f32,
    opacity: f32,
    degrees: f32,
) {
    let scale_x = (width / CANVAS).max(0.01);
    let scale_y = (height / CANVAS).max(0.01);
    let opacity = opacity.clamp(0.0, 1.0);
    let radians = degrees.to_radians();
    let (sin, cos) = radians.sin_cos();
    let place = |local: Vec2| {
        let scaled = Vec2::new(local.x * scale_x, local.y * scale_y);
        if degrees == 0.0 {
            center + scaled
        } else {
            center
                + Vec2::new(
                    scaled.x * cos - scaled.y * sin,
                    scaled.x * sin + scaled.y * cos,
                )
        }
    };
    if !shape.mesh.is_empty() {
        let mut mesh = shape.mesh.clone();
        for vertex in &mut mesh.vertices {
            let local = vertex.pos.to_vec2() - Vec2::splat(CANVAS * 0.5);
            vertex.pos = place(local);
            vertex.color = with_alpha(vertex.color, opacity);
        }
        painter.add(Shape::mesh(mesh));
    }
    for stroke in &shape.strokes {
        let points: Vec<Pos2> = stroke
            .points
            .iter()
            .map(|point| place(point.to_vec2() - Vec2::splat(CANVAS * 0.5)))
            .collect();
        if points.len() < 2 {
            continue;
        }
        let stroke_style = Stroke::new(
            (stroke.width * scale_x.min(scale_y)).max(0.5),
            with_alpha(stroke.color, opacity),
        );
        if let Some(pattern) = &stroke.dash {
            // A dashed outline is painted as separate open runs: a dash may
            // start or end in the middle of a segment, so `closed_line` no
            // longer describes it.
            let mut path = points.clone();
            if stroke.closed {
                path.push(points[0]);
            }
            let scale = scale_x.min(scale_y);
            let pattern: Vec<f32> = pattern.iter().map(|length| length * scale).collect();
            for run in dash_runs(&path, &pattern) {
                painter.add(Shape::line(run, stroke_style));
            }
        } else if stroke.closed {
            painter.add(Shape::closed_line(points, stroke_style));
        } else {
            painter.add(Shape::line(points, stroke_style));
        }
    }
    for text in &shape.texts {
        let local = text.position.to_vec2() - Vec2::splat(CANVAS * 0.5);
        let position = place(local);
        let size = (text.size * scale_y).max(1.0);
        painter.text(
            position,
            text.anchor,
            &text.text,
            FontId::proportional(size),
            with_alpha(text.color, opacity),
        );
    }
}

/// Whether an icon can be baked into a texture: icons carrying text runs are
/// painted as vectors instead, because the text needs the font atlas.
pub fn is_rasterizable(shape: &IconShape) -> bool {
    shape.texts.is_empty() && !shape.is_empty()
}

/// How many texture pixels an icon painted at `width` x `height` points needs
/// at `pixels_per_point`, clamped so a hostile style cannot allocate a huge
/// texture.
pub fn raster_size(width: f32, height: f32, pixels_per_point: f32) -> [u32; 2] {
    let ppp = if pixels_per_point.is_finite() && pixels_per_point > 0.0 {
        pixels_per_point
    } else {
        1.0
    };
    let clamp = |value: f32| -> u32 {
        (value * ppp).round().clamp(1.0, 256.0) as u32
    };
    [clamp(width.max(1.0)), clamp(height.max(1.0))]
}

/// Bakes an icon into an RGBA image of `width` x `height` texels.
///
/// The icon is tessellated by the same egui code that paints it live, then
/// every triangle is rasterised into a 2x supersampled buffer and box-filtered
/// down, which keeps thin strokes and anti-aliased edges readable at 16 px.
/// Returns `None` for icons that cannot be baked (text runs) or that carry no
/// geometry.
pub fn rasterize(shape: &IconShape, width: u32, height: u32) -> Option<egui::ColorImage> {
    if !is_rasterizable(shape) {
        return None;
    }
    let width = width.clamp(1, 256);
    let height = height.clamp(1, 256);
    // Two samples per texel along each axis: enough for smooth edges at icon
    // sizes without multiplying the raster work.
    const SAMPLES: u32 = 2;
    let (super_w, super_h) = (width * SAMPLES, height * SAMPLES);

    thread_local! {
        /// A context reused for every bake: creating one builds a font atlas,
        /// which is far more expensive than the tessellation itself.
        static BAKE_CONTEXT: egui::Context = egui::Context::default();
    }

    let primitives = BAKE_CONTEXT.with(|ctx| {
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let painter = ui.painter().with_clip_rect(Rect::from_min_size(
                Pos2::ZERO,
                Vec2::new(super_w as f32, super_h as f32),
            ));
            paint_sized(
                &painter,
                shape,
                Pos2::new(super_w as f32 * 0.5, super_h as f32 * 0.5),
                super_w as f32,
                super_h as f32,
                1.0,
            );
        });
        output.textures_delta.clear();
        ctx.tessellate(output.shapes, 1.0)
    });

    let mut samples = vec![[0.0_f32; 4]; (super_w * super_h) as usize];
    let mut painted = false;
    for primitive in &primitives {
        let egui::epaint::Primitive::Mesh(mesh) = &primitive.primitive else {
            continue;
        };
        for triangle in mesh.indices.chunks_exact(3) {
            let vertex = |index: u32| mesh.vertices[index as usize];
            raster_triangle(
                &mut samples,
                super_w,
                super_h,
                vertex(triangle[0]),
                vertex(triangle[1]),
                vertex(triangle[2]),
            );
            painted = true;
        }
    }
    if !painted {
        return None;
    }

    let mut pixels = Vec::with_capacity((width * height) as usize);
    for y in 0..height {
        for x in 0..width {
            let mut sum = [0.0_f32; 4];
            for sy in 0..SAMPLES {
                for sx in 0..SAMPLES {
                    let px = x * SAMPLES + sx;
                    let py = y * SAMPLES + sy;
                    let sample = samples[(py * super_w + px) as usize];
                    for channel in 0..4 {
                        sum[channel] += sample[channel];
                    }
                }
            }
            let count = (SAMPLES * SAMPLES) as f32;
            let mut average = sum.map(|channel| channel / count);
            // The buffer is premultiplied; egui textures carry straight alpha.
            let alpha = average[3];
            if alpha > 0.0 {
                for channel in &mut average[..3] {
                    *channel /= alpha;
                }
            }
            let byte = |value: f32| (value.clamp(0.0, 1.0) * 255.0).round() as u8;
            pixels.push(Color32::from_rgba_unmultiplied(
                byte(average[0]),
                byte(average[1]),
                byte(average[2]),
                byte(average[3]),
            ));
        }
    }
    Some(egui::ColorImage::new(
        [width as usize, height as usize],
        pixels,
    ))
}

/// Composites one triangle into the premultiplied sample buffer.
fn raster_triangle(
    samples: &mut [[f32; 4]],
    width: u32,
    height: u32,
    a: egui::epaint::Vertex,
    b: egui::epaint::Vertex,
    c: egui::epaint::Vertex,
) {
    let edge = |from: Pos2, to: Pos2, point: Pos2| {
        (point.x - from.x) * (to.y - from.y) - (point.y - from.y) * (to.x - from.x)
    };
    let signed = edge(a.pos, b.pos, c.pos);
    if !signed.is_finite() || signed.abs() < 1e-6 {
        return;
    }
    // Normalise the winding so the interior is on the positive side of every
    // edge; the fill rule below then only depends on edge directions.
    let (a, b, c) = if signed < 0.0 { (a, c, b) } else { (a, b, c) };
    let area = signed.abs();
    // Top-left rule: a sample exactly on a shared edge belongs to exactly one
    // of the two triangles, so the bake does not composite it twice.
    let top_left = |from: Pos2, to: Pos2| {
        let delta = to - from;
        delta.y > 0.0 || (delta.y == 0.0 && delta.x > 0.0)
    };
    let inside = |value: f32, from: Pos2, to: Pos2| {
        const EPSILON: f32 = 1e-4;
        if value.abs() <= EPSILON {
            top_left(from, to)
        } else {
            value > 0.0
        }
    };
    let min_x = a.pos.x.min(b.pos.x).min(c.pos.x).floor().max(0.0) as u32;
    let max_x = (a.pos.x.max(b.pos.x).max(c.pos.x).ceil() as u32).min(width);
    let min_y = a.pos.y.min(b.pos.y).min(c.pos.y).floor().max(0.0) as u32;
    let max_y = (a.pos.y.max(b.pos.y).max(c.pos.y).ceil() as u32).min(height);
    let color = |vertex: egui::epaint::Vertex| {
        let [r, g, b, a] = vertex.color.to_array().map(|channel| channel as f32 / 255.0);
        [r, g, b, a]
    };
    let (ca, cb, cc) = (color(a), color(b), color(c));
    for y in min_y..max_y {
        for x in min_x..max_x {
            let point = Pos2::new(x as f32 + 0.5, y as f32 + 0.5);
            let e0 = edge(b.pos, c.pos, point);
            let e1 = edge(c.pos, a.pos, point);
            let e2 = edge(a.pos, b.pos, point);
            if !inside(e0, b.pos, c.pos)
                || !inside(e1, c.pos, a.pos)
                || !inside(e2, a.pos, b.pos)
            {
                continue;
            }
            let (wa, wb, wc) = (e0 / area, e1 / area, e2 / area);
            let mut source = [0.0_f32; 4];
            for channel in 0..4 {
                source[channel] = wa * ca[channel] + wb * cb[channel] + wc * cc[channel];
            }
            let alpha = source[3].clamp(0.0, 1.0);
            let target = &mut samples[(y * width + x) as usize];
            let keep = 1.0 - alpha;
            for channel in 0..3 {
                target[channel] = source[channel] * alpha + target[channel] * keep;
            }
            target[3] = alpha + target[3] * keep;
        }
    }
}

/// One element of the document tree. Keeping children (instead of streaming
/// tags) is what makes `<use>` and `clipPath` references resolvable.
#[derive(Clone, Debug)]
struct Element {
    tag: Tag,
    children: Vec<Element>,
    /// Direct character data, used by `<text>` and `<tspan>`.
    text: String,
}

/// A resolved clip region in the coordinate system it is applied in.
#[derive(Clone, Debug, Default)]
struct ClipShape {
    rings: Vec<Vec<Pos2>>,
    even_odd: bool,
}

/// The parsed element tree plus the referenced definitions.
struct RenderCtx<'a> {
    gradients: &'a HashMap<String, Gradient>,
    elements: HashMap<String, &'a Element>,
    clips: HashMap<String, ClipShape>,
    filters: HashMap<String, f32>,
}

fn local_name(name: &str) -> &str {
    name.rsplit(':').next().unwrap_or(name)
}

fn href_id(tag: &Tag) -> Option<&str> {
    tag.attr("xlink:href")
        .or_else(|| tag.attr("href"))
        .and_then(|value| value.trim().strip_prefix('#'))
}

/// An attribute or the matching declaration in the `style` attribute.
fn style_property<'a>(tag: &'a Tag, key: &str) -> Option<&'a str> {
    if let Some(value) = tag.attr(key) {
        return Some(value);
    }
    tag.attr("style")?.split(';').find_map(|declaration| {
        let (name, value) = declaration.split_once(':')?;
        (name.trim() == key).then(|| value.trim())
    })
}

fn url_id(value: &str) -> Option<&str> {
    value
        .trim()
        .strip_prefix("url(#")
        .and_then(|rest| rest.strip_suffix(')'))
}

fn decode_entities(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(index) = rest.find('&') {
        out.push_str(&rest[..index]);
        let Some(end) = rest[index..].find(';') else {
            out.push_str(&rest[index..]);
            return out;
        };
        let entity = &rest[index + 1..index + end];
        let decoded = match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ => entity
                .strip_prefix('#')
                .and_then(|digits| {
                    if let Some(hex) = digits.strip_prefix('x') {
                        u32::from_str_radix(hex, 16).ok()
                    } else {
                        digits.parse::<u32>().ok()
                    }
                })
                .and_then(char::from_u32),
        };
        if let Some(character) = decoded {
            out.push(character);
        } else {
            out.push_str(&rest[index..=index + end]);
        }
        rest = &rest[index + end + 1..];
    }
    out.push_str(rest);
    out
}

fn parse_tree(text: &str) -> Option<Element> {
    let mut parser = Parser {
        text,
        position: 0,
        last_tag_start: 0,
    };
    let mut roots = Vec::new();
    let mut stack: Vec<Element> = Vec::new();
    loop {
        let start = parser.position;
        let Some(tag) = parser.next_tag() else {
            break;
        };
        let segment = &text[start..parser.last_tag_start];
        if !segment.is_empty() && !segment.contains('<') {
            let decoded = decode_entities(segment);
            if !decoded.trim().is_empty()
                && let Some(parent) = stack.last_mut()
            {
                parent.text.push_str(&decoded);
            }
        }
        if tag.closing {
            if let Some(element) = stack.pop() {
                push_element(&mut roots, &mut stack, element);
            }
        } else if tag.self_closing {
            let element = Element {
                tag,
                children: Vec::new(),
                text: String::new(),
            };
            push_element(&mut roots, &mut stack, element);
        } else {
            stack.push(Element {
                tag,
                children: Vec::new(),
                text: String::new(),
            });
        }
    }
    while let Some(element) = stack.pop() {
        push_element(&mut roots, &mut stack, element);
    }
    roots
        .into_iter()
        .find(|element| local_name(&element.tag.name) == "svg")
}

fn push_element(roots: &mut Vec<Element>, stack: &mut [Element], element: Element) {
    if let Some(parent) = stack.last_mut() {
        parent.children.push(element);
    } else {
        roots.push(element);
    }
}

fn index_elements<'a>(element: &'a Element, elements: &mut HashMap<String, &'a Element>) {
    if let Some(id) = element.tag.attr("id") {
        elements.insert(id.to_owned(), element);
    }
    for child in &element.children {
        index_elements(child, elements);
    }
}

fn collect_clips(
    element: &Element,
    elements: &HashMap<String, &Element>,
    clips: &mut HashMap<String, ClipShape>,
) {
    if local_name(&element.tag.name) == "clipPath"
        && let Some(id) = element.tag.attr("id")
    {
        let base = element
            .tag
            .attr("transform")
            .map(parse_transform)
            .unwrap_or_default();
        let mut subpaths = Vec::new();
        for child in &element.children {
            collect_geometry(child, base, elements, &mut subpaths, 0);
        }
        let even_odd = style_property(&element.tag, "clip-rule") != Some("nonzero");
        clips.insert(
            id.to_owned(),
            ClipShape {
                rings: subpaths
                    .into_iter()
                    .filter(|subpath| subpath.points.len() >= 3)
                    .map(|subpath| subpath.points)
                    .collect(),
                even_odd,
            },
        );
    }
    for child in &element.children {
        collect_clips(child, elements, clips);
    }
}

fn collect_geometry(
    element: &Element,
    transform: Transform,
    elements: &HashMap<String, &Element>,
    out: &mut Vec<SubPath>,
    depth: usize,
) {
    if depth > 8 {
        return;
    }
    let name = local_name(&element.tag.name);
    let transform = match element.tag.attr("transform") {
        Some(value) => transform.then(parse_transform(value)),
        None => transform,
    };
    if name == "use" {
        let Some(target) = href_id(&element.tag).and_then(|id| elements.get(id).copied()) else {
            return;
        };
        let x = number(&element.tag, "x").unwrap_or(0.0);
        let y = number(&element.tag, "y").unwrap_or(0.0);
        collect_geometry(
            target,
            transform.then(Transform::translate(x, y)),
            elements,
            out,
            depth + 1,
        );
        return;
    }
    if matches!(name, "g" | "svg" | "a" | "switch" | "symbol" | "clipPath") {
        for child in &element.children {
            collect_geometry(child, transform, elements, out, depth + 1);
        }
        return;
    }
    let mut subpaths = element_subpaths(&element.tag);
    for subpath in &mut subpaths {
        for point in &mut subpath.points {
            *point = transform.apply(*point);
        }
    }
    out.extend(subpaths);
}

fn collect_filters(element: &Element, filters: &mut HashMap<String, f32>) {
    if local_name(&element.tag.name) == "filter"
        && let Some(id) = element.tag.attr("id")
    {
        let radius = filter_radius(element);
        if radius > 0.0 {
            filters.insert(id.to_owned(), radius);
        }
    }
    for child in &element.children {
        collect_filters(child, filters);
    }
}

fn filter_radius(element: &Element) -> f32 {
    let name = local_name(&element.tag.name);
    if name == "feGaussianBlur"
        && let Some(value) = element.tag.attr("stdDeviation")
    {
        let mut parts = value
            .split(|character: char| character == ',' || character.is_ascii_whitespace())
            .filter(|part| !part.trim().is_empty())
            .filter_map(|part| part.trim().parse::<f32>().ok());
        let first = parts.next().unwrap_or(0.0);
        let second = parts.next().unwrap_or(first);
        return first.max(second);
    }
    element
        .children
        .iter()
        .map(filter_radius)
        .fold(0.0_f32, f32::max)
}

fn root_transform(root: &Element) -> Transform {
    let width = root
        .tag
        .attr("width")
        .and_then(parse_length)
        .unwrap_or(32.0);
    let height = root
        .tag
        .attr("height")
        .and_then(parse_length)
        .unwrap_or(32.0);
    let (min_x, min_y, view_width, view_height) = root
        .tag
        .attr("viewBox")
        .map(parse_view_box)
        .unwrap_or((0.0, 0.0, width, height));
    let view_width = if view_width > 0.0 { view_width } else { width };
    let view_height = if view_height > 0.0 { view_height } else { height };
    let scale = (CANVAS / view_width).min(CANVAS / view_height);
    let offset_x = (CANVAS - view_width * scale) * 0.5;
    let offset_y = (CANVAS - view_height * scale) * 0.5;
    Transform::translate(offset_x, offset_y)
        .then(Transform::scale(scale, scale))
        .then(Transform::translate(-min_x, -min_y))
}

fn root_size(root: &Element) -> (f32, f32) {
    let width = root
        .tag
        .attr("width")
        .and_then(parse_length)
        .unwrap_or(32.0);
    let height = root
        .tag
        .attr("height")
        .and_then(parse_length)
        .unwrap_or(32.0);
    (width.max(1.0), height.max(1.0))
}

/// The root viewport in the 32 unit canvas: where the SVG's viewBox lands after
/// [`root_transform`], including the `preserveAspectRatio` letterboxing.
///
/// SVG renderers clip everything to this rectangle. The bundled icons are
/// hand-drawn in Inkscape and a few carry stray shapes (or background rects)
/// far outside their viewBox, which without clipping paint giant artefacts
/// hundreds of pixels away from the node that uses the icon.
fn root_viewport(root: &Element) -> Rect {
    let width = root
        .tag
        .attr("width")
        .and_then(parse_length)
        .unwrap_or(32.0);
    let height = root
        .tag
        .attr("height")
        .and_then(parse_length)
        .unwrap_or(32.0);
    let (min_x, min_y, view_width, view_height) = root
        .tag
        .attr("viewBox")
        .map(parse_view_box)
        .unwrap_or((0.0, 0.0, width, height));
    let view_width = if view_width > 0.0 { view_width } else { width };
    let view_height = if view_height > 0.0 { view_height } else { height };
    let transform = root_transform(root);
    Rect::from_two_pos(
        transform.apply(Pos2::new(min_x, min_y)),
        transform.apply(Pos2::new(min_x + view_width, min_y + view_height)),
    )
}

/// Slack around the viewport, in canvas units, so float rounding at the edge
/// does not drop a shape that ends exactly on it.
const VIEWPORT_TOLERANCE: f32 = 0.01;

/// Drops or clips everything outside the root viewport, the way an SVG
/// renderer would: mesh triangles are clipped, stroke runs are cut at the
/// edge, and text anchored outside is dropped.
fn clip_to_viewport(shape: &mut IconShape, viewport: Rect) {
    let rect = viewport.expand(VIEWPORT_TOLERANCE);
    shape.mesh = clip_mesh(&shape.mesh, rect);
    shape.strokes = shape
        .strokes
        .iter()
        .flat_map(|stroke| clip_stroke(stroke, rect))
        .collect();
    shape.texts.retain(|text| rect.contains(text.position));
}

/// Clips every triangle of `mesh` to `rect`, interpolating vertex colours at
/// the cut edges.
fn clip_mesh(mesh: &Mesh, rect: Rect) -> Mesh {
    let mut out = Mesh::default();
    for triangle in mesh.indices.chunks_exact(3) {
        let Some(a) = mesh.vertices.get(triangle[0] as usize) else {
            continue;
        };
        let Some(b) = mesh.vertices.get(triangle[1] as usize) else {
            continue;
        };
        let Some(c) = mesh.vertices.get(triangle[2] as usize) else {
            continue;
        };
        let polygon = clip_polygon(
            vec![(a.pos, a.color), (b.pos, b.color), (c.pos, c.color)],
            rect,
        );
        if polygon.len() < 3 {
            continue;
        }
        let base = out.vertices.len() as u32;
        for (position, color) in &polygon {
            out.colored_vertex(*position, *color);
        }
        for index in 1..polygon.len() - 1 {
            let (first, second, third) = (
                polygon[0].0,
                polygon[index].0,
                polygon[index + 1].0,
            );
            let area = (second.x - first.x) * (third.y - first.y)
                - (second.y - first.y) * (third.x - first.x);
            if area.abs() > 1e-6 {
                out.add_triangle(base, base + index as u32, base + index as u32 + 1);
            }
        }
    }
    out
}

/// Sutherland-Hodgman clipping of a coloured polygon against an axis-aligned
/// rectangle.
fn clip_polygon(points: Vec<(Pos2, Color32)>, rect: Rect) -> Vec<(Pos2, Color32)> {
    let mut polygon = points;
    for edge in [
        Edge::Left(rect.min.x),
        Edge::Right(rect.max.x),
        Edge::Top(rect.min.y),
        Edge::Bottom(rect.max.y),
    ] {
        if polygon.is_empty() {
            break;
        }
        let mut clipped = Vec::with_capacity(polygon.len() + 2);
        for index in 0..polygon.len() {
            let (from, from_color) = polygon[index];
            let (to, to_color) = polygon[(index + 1) % polygon.len()];
            let from_distance = edge.distance(from);
            let to_distance = edge.distance(to);
            let from_inside = from_distance >= 0.0;
            let to_inside = to_distance >= 0.0;
            if from_inside {
                clipped.push((from, from_color));
            }
            if from_inside != to_inside {
                let span = from_distance - to_distance;
                let t = if span.abs() > 1e-9 {
                    (from_distance / span).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                clipped.push((
                    edge.intersection(from, to, t),
                    lerp_color(from_color, to_color, t),
                ));
            }
        }
        polygon = clipped;
    }
    polygon
}

/// One side of the clipping rectangle.
#[derive(Clone, Copy)]
enum Edge {
    Left(f32),
    Right(f32),
    Top(f32),
    Bottom(f32),
}

impl Edge {
    /// Positive inside the rectangle, negative outside.
    fn distance(self, point: Pos2) -> f32 {
        match self {
            Edge::Left(x) => point.x - x,
            Edge::Right(x) => x - point.x,
            Edge::Top(y) => point.y - y,
            Edge::Bottom(y) => y - point.y,
        }
    }

    fn coordinate(self) -> f32 {
        match self {
            Edge::Left(value) | Edge::Right(value) | Edge::Top(value) | Edge::Bottom(value) => value,
        }
    }

    fn intersection(self, from: Pos2, to: Pos2, t: f32) -> Pos2 {
        match self {
            Edge::Left(_) | Edge::Right(_) => {
                Pos2::new(self.coordinate(), from.y + (to.y - from.y) * t)
            }
            Edge::Top(_) | Edge::Bottom(_) => {
                Pos2::new(from.x + (to.x - from.x) * t, self.coordinate())
            }
        }
    }
}

/// Linear blend of two (premultiplied) vertex colours.
fn lerp_color(from: Color32, to: Color32, t: f32) -> Color32 {
    let mix = |a: u8, b: u8| {
        (f32::from(a) + (f32::from(b) - f32::from(a)) * t)
            .round()
            .clamp(0.0, 255.0) as u8
    };
    Color32::from_rgba_premultiplied(
        mix(from.r(), to.r()),
        mix(from.g(), to.g()),
        mix(from.b(), to.b()),
        mix(from.a(), to.a()),
    )
}

/// Clips one stroke polyline to `rect`, returning the inside runs as open
/// strokes. A stroke whose points are all inside is returned unchanged, so
/// ordinary icons keep their exact geometry and closed outline.
fn clip_stroke(stroke: &IconStroke, rect: Rect) -> Vec<IconStroke> {
    if stroke.points.iter().all(|point| rect.contains(*point)) {
        return vec![stroke.clone()];
    }
    let mut points = stroke.points.clone();
    if stroke.closed && !points.is_empty() {
        points.push(points[0]);
    }
    let mut runs: Vec<Vec<Pos2>> = Vec::new();
    let mut current: Vec<Pos2> = Vec::new();
    let flush = |current: &mut Vec<Pos2>, runs: &mut Vec<Vec<Pos2>>| {
        if current.len() >= 2 {
            runs.push(std::mem::take(current));
        } else {
            current.clear();
        }
    };
    for pair in points.windows(2) {
        match clip_segment(pair[0], pair[1], rect) {
            Some((from, to)) => {
                let joins = current.last().is_some_and(|last| last.distance(from) < 1e-3);
                if joins {
                    current.push(to);
                } else {
                    flush(&mut current, &mut runs);
                    current.push(from);
                    current.push(to);
                }
            }
            None => flush(&mut current, &mut runs),
        }
    }
    flush(&mut current, &mut runs);
    // A closed outline cut by the viewport may have its seam at the start of
    // the first run: join the last run to the first so the edge is continuous.
    if stroke.closed && runs.len() > 1 {
        let seam_matches = runs
            .last()
            .and_then(|run| run.last())
            .zip(runs.first().and_then(|run| run.first()))
            .is_some_and(|(end, start)| end.distance(*start) < 1e-3);
        if seam_matches {
            let mut last = runs.pop().expect("runs is not empty");
            last.extend_from_slice(&runs[0]);
            runs[0] = last;
        }
    }
    runs.into_iter()
        .map(|points| IconStroke {
            points,
            closed: false,
            color: stroke.color,
            width: stroke.width,
            dash: stroke.dash.clone(),
        })
        .collect()
}

/// Liang-Barsky segment/rectangle clipping: the part of `from..to` inside
/// `rect`, or `None` when the segment misses it.
fn clip_segment(from: Pos2, to: Pos2, rect: Rect) -> Option<(Pos2, Pos2)> {
    let delta = to - from;
    let mut start = 0.0_f32;
    let mut end = 1.0_f32;
    for (direction, distance) in [
        (-delta.x, from.x - rect.min.x),
        (delta.x, rect.max.x - from.x),
        (-delta.y, from.y - rect.min.y),
        (delta.y, rect.max.y - from.y),
    ] {
        if direction.abs() < 1e-9 {
            if distance < 0.0 {
                return None;
            }
            continue;
        }
        let t = distance / direction;
        if direction < 0.0 {
            if t > end {
                return None;
            }
            start = start.max(t);
        } else {
            if t < start {
                return None;
            }
            end = end.min(t);
        }
    }
    Some((from + delta * start, from + delta * end))
}

fn element_subpaths(tag: &Tag) -> Vec<SubPath> {
    let mut subpaths = Vec::new();
    match local_name(&tag.name) {
        "path" => {
            if let Some(data) = tag.attr("d") {
                flatten_path(data, &mut subpaths);
            }
        }
        "rect" => rect_subpath(tag, &mut subpaths),
        "circle" | "ellipse" => ellipse_subpath(tag, local_name(&tag.name) == "circle", &mut subpaths),
        "polygon" | "polyline" => {
            polygon_subpath(tag, local_name(&tag.name) == "polygon", &mut subpaths)
        }
        "line" => {
            let x1 = number(tag, "x1").unwrap_or(0.0);
            let y1 = number(tag, "y1").unwrap_or(0.0);
            let x2 = number(tag, "x2").unwrap_or(0.0);
            let y2 = number(tag, "y2").unwrap_or(0.0);
            subpaths.push(SubPath {
                points: vec![Pos2::new(x1, y1), Pos2::new(x2, y2)],
                closed: false,
            });
        }
        _ => {}
    }
    subpaths
}

fn transform_clip(clip: &ClipShape, transform: Transform) -> ClipShape {
    ClipShape {
        rings: clip
            .rings
            .iter()
            .map(|ring| ring.iter().map(|point| transform.apply(*point)).collect())
            .collect(),
        even_odd: clip.even_odd,
    }
}

/// How much one filtered element should be blurred, in its own units.
fn element_filter_radius(element: &Element, ctx: &RenderCtx<'_>) -> Option<f32> {
    let id = url_id(style_property(&element.tag, "filter")?)?;
    ctx.filters.get(id).copied()
}

fn render_element(
    element: &Element,
    transform: Transform,
    parent_paint: Paint,
    ctx: &RenderCtx<'_>,
    out: &mut IconShape,
    clip: Option<&ClipShape>,
    depth: usize,
) {
    if depth > 16 {
        return;
    }
    if let Some(radius) = element_filter_radius(element, ctx) {
        let scale = (transform.a * transform.d - transform.b * transform.c)
            .abs()
            .sqrt()
            .max(0.01);
        let mut filtered = IconShape::default();
        render_element_inner(
            element,
            transform,
            parent_paint,
            ctx,
            &mut filtered,
            clip,
            depth + 1,
        );
        blur_into(out, &filtered, radius * scale);
    } else {
        render_element_inner(element, transform, parent_paint, ctx, out, clip, depth);
    }
}

fn render_element_inner(
    element: &Element,
    transform: Transform,
    parent_paint: Paint,
    ctx: &RenderCtx<'_>,
    out: &mut IconShape,
    clip: Option<&ClipShape>,
    depth: usize,
) {
    let name = local_name(&element.tag.name);
    if matches!(
        name,
        "defs"
            | "clipPath"
            | "mask"
            | "filter"
            | "linearGradient"
            | "radialGradient"
            | "style"
            | "title"
            | "metadata"
            | "pattern"
            | "marker"
            | "symbol"
    ) {
        return;
    }
    let transform = match element.tag.attr("transform") {
        Some(value) => transform.then(parse_transform(value)),
        None => transform,
    };
    let mut paint = parent_paint;
    apply_paint(&mut paint, &element.tag, ctx.gradients);

    let clipped;
    let clip = if let Some(id) = style_property(&element.tag, "clip-path").and_then(url_id) {
        if let Some(shape) = ctx.clips.get(id) {
            clipped = transform_clip(shape, transform);
            Some(&clipped)
        } else {
            clip
        }
    } else {
        clip
    };

    match name {
        "g" | "svg" | "a" | "switch" => {
            for child in &element.children {
                render_element(child, transform, paint.clone(), ctx, out, clip, depth + 1);
            }
        }
        "use" => render_use(element, transform, paint.clone(), ctx, out, clip, depth),
        "text" => render_text(element, transform, paint.clone(), ctx, out, depth),
        _ => render_shape(element, transform, paint, ctx.gradients, out, clip),
    }
}

fn render_use(
    element: &Element,
    transform: Transform,
    paint: Paint,
    ctx: &RenderCtx<'_>,
    out: &mut IconShape,
    clip: Option<&ClipShape>,
    depth: usize,
) {
    let Some(target) = href_id(&element.tag).and_then(|id| ctx.elements.get(id).copied()) else {
        return;
    };
    let x = number(&element.tag, "x").unwrap_or(0.0);
    let y = number(&element.tag, "y").unwrap_or(0.0);
    let mut transform = transform.then(Transform::translate(x, y));
    if local_name(&target.tag.name) == "symbol" {
        if let Some(view_box) = target.tag.attr("viewBox") {
            let (min_x, min_y, view_width, view_height) = parse_view_box(view_box);
            let width = number(&element.tag, "width")
                .or_else(|| number(&target.tag, "width"))
                .unwrap_or(view_width);
            let height = number(&element.tag, "height")
                .or_else(|| number(&target.tag, "height"))
                .unwrap_or(view_height);
            if view_width > 0.0 && view_height > 0.0 {
                transform = transform
                    .then(Transform::scale(width / view_width, height / view_height))
                    .then(Transform::translate(-min_x, -min_y));
            }
        }
        for child in &target.children {
            render_element(child, transform, paint.clone(), ctx, out, clip, depth + 1);
        }
    } else {
        render_element(target, transform, paint, ctx, out, clip, depth + 1);
    }
}

#[derive(Clone, Copy, Debug)]
struct TextState {
    x: f32,
    y: f32,
    size: f32,
    anchor: Align2,
}

fn text_state(tag: &Tag, inherited: TextState) -> TextState {
    let x = number(tag, "x").unwrap_or(inherited.x);
    let y = number(tag, "y").unwrap_or(inherited.y);
    let size = style_property(tag, "font-size")
        .and_then(parse_length)
        .unwrap_or(inherited.size);
    let anchor = match style_property(tag, "text-anchor") {
        Some("middle") => Align2::CENTER_BOTTOM,
        Some("end") => Align2::RIGHT_BOTTOM,
        Some("start") => Align2::LEFT_BOTTOM,
        _ => inherited.anchor,
    };
    TextState {
        x,
        y,
        size,
        anchor,
    }
}

fn text_run(
    element: &Element,
    transform: Transform,
    paint: Paint,
    state: TextState,
    out: &mut IconShape,
) {
    let text = decode_entities(element.text.trim());
    if text.is_empty() {
        return;
    }
    let Some(color) = paint.fill_color().or_else(|| paint.stroke_color()) else {
        return;
    };
    let scale = (transform.a * transform.d - transform.b * transform.c)
        .abs()
        .sqrt()
        .max(0.01);
    out.texts.push(IconText {
        text,
        position: transform.apply(Pos2::new(state.x, state.y)),
        size: state.size * scale,
        color,
        anchor: state.anchor,
    });
}

fn render_text(
    element: &Element,
    transform: Transform,
    paint: Paint,
    ctx: &RenderCtx<'_>,
    out: &mut IconShape,
    depth: usize,
) {
    if depth > 16 {
        return;
    }
    let state = text_state(
        &element.tag,
        TextState {
            x: 0.0,
            y: 0.0,
            size: 16.0,
            anchor: Align2::LEFT_BOTTOM,
        },
    );
    text_run(element, transform, paint.clone(), state, out);
    for child in &element.children {
        if local_name(&child.tag.name) != "tspan" {
            continue;
        }
        render_tspan(child, transform, paint.clone(), state, ctx, out, depth + 1);
    }
}

fn render_tspan(
    element: &Element,
    transform: Transform,
    parent_paint: Paint,
    parent_state: TextState,
    ctx: &RenderCtx<'_>,
    out: &mut IconShape,
    depth: usize,
) {
    if depth > 16 {
        return;
    }
    let transform = match element.tag.attr("transform") {
        Some(value) => transform.then(parse_transform(value)),
        None => transform,
    };
    let mut paint = parent_paint;
    apply_paint(&mut paint, &element.tag, ctx.gradients);
    let state = text_state(&element.tag, parent_state);
    text_run(element, transform, paint.clone(), state, out);
    for child in &element.children {
        if local_name(&child.tag.name) == "tspan" {
            render_tspan(child, transform, paint.clone(), state, ctx, out, depth + 1);
        }
    }
}

fn render_shape(
    element: &Element,
    transform: Transform,
    paint: Paint,
    gradients: &HashMap<String, Gradient>,
    out: &mut IconShape,
    clip: Option<&ClipShape>,
) {
    let mut subpaths = element_subpaths(&element.tag);
    if subpaths.is_empty() {
        return;
    }
    // Gradient coordinates live in the element's user space: keep the inverse
    // transform and the element bounds there for the per-vertex colouring.
    let inverse = transform.invert();
    let to_user = |point: Pos2| inverse.map(|inverse| inverse.apply(point)).unwrap_or(point);
    // The points are still in user space here, the space gradients use.
    let bounds = subpaths
        .iter()
        .flat_map(|subpath| subpath.points.iter())
        .fold(Rect::NOTHING, |rect, point| {
            rect.union(Rect::from_min_max(*point, *point))
        });
    for subpath in &mut subpaths {
        for point in &mut subpath.points {
            *point = transform.apply(*point);
        }
    }
    let fill_start = out.mesh.vertices.len();
    if let Some(fill) = paint.fill_color() {
        let rings: Vec<Vec<Pos2>> = subpaths
            .iter()
            .filter(|subpath| subpath.points.len() >= 3)
            .map(|subpath| subpath.points.clone())
            .collect();
        if !rings.is_empty() {
            if let Some(clip) = clip {
                crate::area::fill_mesh_step_clipped(
                    &mut out.mesh,
                    &rings,
                    fill,
                    0.2,
                    paint.fill_even_odd,
                    &clip.rings,
                    clip.even_odd,
                );
            } else {
                crate::area::fill_mesh_step(
                    &mut out.mesh,
                    &rings,
                    fill,
                    0.2,
                    paint.fill_even_odd,
                );
            }
        }
    }
    if let Some(gradient) = paint
        .fill_gradient
        .as_ref()
        .and_then(|id| gradients.get(id))
    {
        let alpha = paint.fill_opacity * paint.opacity;
        for vertex in &mut out.mesh.vertices[fill_start..] {
            let color = gradient.color_at(gradient.parameter_at(to_user(vertex.pos), bounds));
            vertex.color = fade(color, alpha);
        }
    }
    let stroke_start = out.strokes.len();
    if let Some(color) = paint.stroke_color()
        && paint.stroke_width > 0.0
    {
        let stroke_scale = (transform.a * transform.d - transform.b * transform.c)
            .abs()
            .sqrt();
        for subpath in &subpaths {
            if subpath.points.len() < 2 {
                continue;
            }
            let mut points = subpath.points.clone();
            if subpath.closed {
                points.push(points[0]);
            }
            let runs = match clip {
                Some(clip) => clip_points(&points, clip),
                None => vec![points],
            };
            for points in runs {
                if points.len() < 2 {
                    continue;
                }
                out.strokes.push(IconStroke {
                    points,
                    closed: subpath.closed,
                    color,
                    width: paint.stroke_width * stroke_scale,
                    dash: paint.dash.clone(),
                });
            }
        }
    }
    if let Some(gradient) = paint
        .stroke_gradient
        .as_ref()
        .and_then(|id| gradients.get(id))
    {
        // A stroke is one colour here: sample the gradient at its middle, the
        // closest a single-colour outline can get to a gradient stroke.
        let alpha = paint.stroke_opacity * paint.opacity;
        for stroke in &mut out.strokes[stroke_start..] {
            let middle = stroke
                .points
                .get(stroke.points.len() / 2)
                .copied()
                .unwrap_or_default();
            let color = gradient.color_at(gradient.parameter_at(to_user(middle), bounds));
            stroke.color = fade(color, alpha);
        }
    }
}

/// Keeps the parts of a stroke that fall inside a clip region.
fn clip_points(points: &[Pos2], clip: &ClipShape) -> Vec<Vec<Pos2>> {
    let mut runs = Vec::new();
    let mut current = Vec::new();
    for point in points {
        if crate::area::contains_point(&clip.rings, *point) {
            current.push(*point);
        } else if current.len() >= 2 {
            runs.push(std::mem::take(&mut current));
        } else {
            current.clear();
        }
    }
    if current.len() >= 2 {
        runs.push(current);
    }
    runs
}

fn merge_shifted(out: &mut IconShape, shape: &IconShape, offset: Vec2, weight: f32) {
    if !shape.mesh.is_empty() {
        let mut mesh = shape.mesh.clone();
        for vertex in &mut mesh.vertices {
            vertex.pos += offset;
            vertex.color = with_alpha(vertex.color, weight);
        }
        let base = out.mesh.vertices.len() as u32;
        out.mesh.vertices.extend(mesh.vertices);
        out.mesh
            .indices
            .extend(mesh.indices.iter().map(|index| index + base));
    }
    for stroke in &shape.strokes {
        out.strokes.push(IconStroke {
            points: stroke.points.iter().map(|point| *point + offset).collect(),
            closed: stroke.closed,
            color: with_alpha(stroke.color, weight),
            width: stroke.width,
            dash: stroke.dash.clone(),
        });
    }
    for text in &shape.texts {
        out.texts.push(IconText {
            text: text.text.clone(),
            position: text.position + offset,
            size: text.size,
            color: with_alpha(text.color, weight),
            anchor: text.anchor,
        });
    }
}

/// Approximates `feGaussianBlur` by compositing a few offset copies. The
/// bundled styles only use blur for soft shadows, so a nine-tap kernel is
/// enough at icon size.
fn blur_into(out: &mut IconShape, shape: &IconShape, radius: f32) {
    if radius <= 0.05 {
        merge_shifted(out, shape, Vec2::ZERO, 1.0);
        return;
    }
    const TAPS: [(f32, f32); 9] = [
        (0.0, 0.0),
        (-1.0, 0.0),
        (1.0, 0.0),
        (0.0, -1.0),
        (0.0, 1.0),
        (-0.7, -0.7),
        (0.7, -0.7),
        (-0.7, 0.7),
        (0.7, 0.7),
    ];
    for (x, y) in TAPS {
        merge_shifted(out, shape, Vec2::new(x * radius, y * radius), 0.3);
    }
}

/// Parses one SVG document into an [`IconShape`].
pub fn parse(text: &str) -> Option<IconShape> {
    let (mut shape, viewport) = render_document(text)?;
    // An SVG paints only inside its viewport; stray artwork outside the
    // viewBox must not leak into the icon.
    clip_to_viewport(&mut shape, viewport);
    Some(shape)
}

/// The rendered shape before viewport clipping, with the viewport it will be
/// clipped to. Tests use it to audit what the bundled SVGs draw outside their
/// own viewBox.
fn render_document(text: &str) -> Option<(IconShape, Rect)> {
    let root = parse_tree(text)?;
    let (natural_width, natural_height) = root_size(&root);
    let mut elements = HashMap::new();
    index_elements(&root, &mut elements);
    let mut gradients = HashMap::new();
    collect_gradients(&root, &mut gradients);
    let mut clips = HashMap::new();
    collect_clips(&root, &elements, &mut clips);
    let mut filters = HashMap::new();
    collect_filters(&root, &mut filters);
    let ctx = RenderCtx {
        gradients: &gradients,
        elements,
        clips,
        filters,
    };
    let mut out = IconShape {
        natural_width,
        natural_height,
        ..IconShape::default()
    };
    render_element(&root, root_transform(&root), Paint::default(), &ctx, &mut out, None, 0);
    Some((out, root_viewport(&root)))
}

/// One `<stop>` of a gradient.
#[derive(Clone, Debug)]
struct GradientStop {
    offset: f32,
    color: Color32,
}

/// How a gradient's coordinates map onto the painted element.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GradientUnits {
    /// Fractions of the element's bounding box (the SVG default).
    ObjectBoundingBox,
    /// The element's own user-space coordinates.
    UserSpaceOnUse,
}

/// What happens past the ends of a gradient.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GradientSpread {
    Pad,
    Repeat,
    Reflect,
}

/// The geometry of a gradient in its own coordinate system.
#[derive(Clone, Copy, Debug)]
enum GradientKind {
    Linear {
        x1: f32,
        y1: f32,
        x2: f32,
        y2: f32,
    },
    Radial {
        cx: f32,
        cy: f32,
        r: f32,
    },
}

/// A parsed SVG gradient: its stops, coordinate system and geometry.
#[derive(Clone, Debug)]
struct Gradient {
    stops: Vec<GradientStop>,
    kind: GradientKind,
    units: GradientUnits,
    spread: GradientSpread,
    /// `gradientTransform`, applied on top of the unit mapping.
    transform: Transform,
    /// The `xlink:href` target this gradient inherits stops from.
    href: Option<String>,
}

impl Gradient {
    /// The interpolated colour at parameter `t`, honouring the spread method.
    fn color_at(&self, t: f32) -> Color32 {
        if self.stops.is_empty() {
            return Color32::from_gray(128);
        }
        let t = match self.spread {
            GradientSpread::Pad => t.clamp(0.0, 1.0),
            GradientSpread::Repeat => t.rem_euclid(1.0),
            GradientSpread::Reflect => {
                let t = t.rem_euclid(2.0);
                if t > 1.0 { 2.0 - t } else { t }
            }
        };
        let stops = &self.stops;
        if t <= stops[0].offset {
            return stops[0].color;
        }
        for pair in stops.windows(2) {
            let (first, second) = (&pair[0], &pair[1]);
            if t <= second.offset {
                let span = second.offset - first.offset;
                if span <= 1e-6 {
                    return second.color;
                }
                return mix_stop_color(first.color, second.color, (t - first.offset) / span);
            }
        }
        stops[stops.len() - 1].color
    }

    /// The gradient parameter at `point`, given in the element's user space,
    /// with `bounds` the element's bounding box there.
    fn parameter_at(&self, point: Pos2, bounds: Rect) -> f32 {
        let local = match self.units {
            GradientUnits::UserSpaceOnUse => point,
            GradientUnits::ObjectBoundingBox => Pos2::new(
                if bounds.width() > 0.0 {
                    (point.x - bounds.min.x) / bounds.width()
                } else {
                    0.0
                },
                if bounds.height() > 0.0 {
                    (point.y - bounds.min.y) / bounds.height()
                } else {
                    0.0
                },
            ),
        };
        let local = self
            .transform
            .invert()
            .map(|inverse| inverse.apply(local))
            .unwrap_or(local);
        match self.kind {
            GradientKind::Linear { x1, y1, x2, y2 } => {
                let (dx, dy) = (x2 - x1, y2 - y1);
                let length = dx * dx + dy * dy;
                if length <= 1e-9 {
                    0.0
                } else {
                    ((local.x - x1) * dx + (local.y - y1) * dy) / length
                }
            }
            GradientKind::Radial { cx, cy, r } => {
                if r <= 1e-9 {
                    0.0
                } else {
                    (local - Pos2::new(cx, cy)).length() / r
                }
            }
        }
    }
}

/// Mixes two gradient stop colours. `Color32` is premultiplied, so the
/// components blend linearly without a second alpha multiply.
fn mix_stop_color(from: Color32, to: Color32, t: f32) -> Color32 {
    let mix = |a: u8, b: u8| (f32::from(a) + (f32::from(b) - f32::from(a)) * t).round() as u8;
    Color32::from_rgba_premultiplied(
        mix(from.r(), to.r()),
        mix(from.g(), to.g()),
        mix(from.b(), to.b()),
        mix(from.a(), to.a()),
    )
}

/// Scales a premultiplied colour's alpha (and its premultiplied components)
/// by `opacity`.
fn fade(color: Color32, opacity: f32) -> Color32 {
    let opacity = opacity.clamp(0.0, 1.0);
    let scale = |component: u8| (f32::from(component) * opacity).round() as u8;
    Color32::from_rgba_premultiplied(
        scale(color.r()),
        scale(color.g()),
        scale(color.b()),
        scale(color.a()),
    )
}

/// Collects every `<linearGradient>`/`<radialGradient>` by id, resolving
/// `xlink:href` stop inheritance after the whole tree is read so a forward
/// reference works like a backward one.
fn collect_gradients(root: &Element, gradients: &mut HashMap<String, Gradient>) {
    fn walk(element: &Element, gradients: &mut HashMap<String, Gradient>) {
        let name = local_name(&element.tag.name);
        if matches!(name, "linearGradient" | "radialGradient")
            && let Some(id) = element.tag.attr("id")
        {
            let gradient = parse_gradient(element);
            gradients.insert(id.to_owned(), gradient);
        }
        for child in &element.children {
            walk(child, gradients);
        }
    }
    walk(root, gradients);
    for _ in 0..4 {
        let pending: Vec<String> = gradients
            .iter()
            .filter(|(_, gradient)| gradient.stops.is_empty() && gradient.href.is_some())
            .map(|(id, _)| id.clone())
            .collect();
        if pending.is_empty() {
            break;
        }
        for id in pending {
            let href = gradients[&id].href.clone().unwrap_or_default();
            let stops = gradients.get(&href).map(|gradient| gradient.stops.clone());
            if let Some(stops) = stops.filter(|stops| !stops.is_empty()) {
                gradients.get_mut(&id).expect("listed above").stops = stops;
            }
        }
    }
    gradients.retain(|_, gradient| !gradient.stops.is_empty());
}

/// Parses one gradient element: its geometry, coordinate system and stops.
fn parse_gradient(element: &Element) -> Gradient {
    let name = local_name(&element.tag.name);
    let coordinate = |key: &str, default: f32| {
        element
            .tag
            .attr(key)
            .and_then(parse_gradient_number)
            .unwrap_or(default)
    };
    let kind = if name == "radialGradient" {
        GradientKind::Radial {
            cx: coordinate("cx", 0.5),
            cy: coordinate("cy", 0.5),
            r: coordinate("r", 0.5),
        }
    } else {
        GradientKind::Linear {
            x1: coordinate("x1", 0.0),
            y1: coordinate("y1", 0.0),
            x2: coordinate("x2", 1.0),
            y2: coordinate("y2", 0.0),
        }
    };
    let units = match element.tag.attr("gradientUnits") {
        Some("userSpaceOnUse") => GradientUnits::UserSpaceOnUse,
        _ => GradientUnits::ObjectBoundingBox,
    };
    let spread = match element.tag.attr("spreadMethod") {
        Some("repeat") => GradientSpread::Repeat,
        Some("reflect") => GradientSpread::Reflect,
        _ => GradientSpread::Pad,
    };
    let transform = element
        .tag
        .attr("gradientTransform")
        .map(parse_transform)
        .unwrap_or_default();
    let mut stops = Vec::new();
    for child in &element.children {
        if local_name(&child.tag.name) != "stop" {
            continue;
        }
        let offset = style_property(&child.tag, "offset")
            .and_then(parse_gradient_number)
            .unwrap_or(0.0)
            .clamp(0.0, 1.0);
        let color = style_property(&child.tag, "stop-color")
            .and_then(parse_color)
            .unwrap_or(Color32::BLACK);
        let opacity = style_property(&child.tag, "stop-opacity")
            .and_then(parse_float)
            .unwrap_or(1.0)
            .clamp(0.0, 1.0);
        stops.push(GradientStop {
            offset,
            color: with_alpha(color, opacity),
        });
    }
    stops.sort_by(|left, right| left.offset.total_cmp(&right.offset));
    Gradient {
        stops,
        kind,
        units,
        spread,
        transform,
        href: href_id(&element.tag).map(str::to_owned),
    }
}

/// A gradient coordinate: a number or a percentage of the unit box.
fn parse_gradient_number(value: &str) -> Option<f32> {
    let value = value.trim();
    if let Some(percent) = value.strip_suffix('%') {
        return percent.trim().parse::<f32>().ok().map(|value| value / 100.0);
    }
    value.parse().ok()
}

fn apply_paint(paint: &mut Paint, tag: &Tag, gradients: &HashMap<String, Gradient>) {
    let mut apply = |key: &str, value: &str| match key {
        "fill" => {
            paint.fill_gradient = url_id(value).map(str::to_owned);
            paint.fill = parse_paint_with(value, gradients);
        }
        "stroke" => {
            paint.stroke_gradient = url_id(value).map(str::to_owned);
            paint.stroke = parse_paint_with(value, gradients);
        }
        "stroke-width" => paint.stroke_width = parse_length(value).unwrap_or(paint.stroke_width),
        "fill-rule" => paint.fill_even_odd = value.trim() == "evenodd",
        "opacity" => paint.opacity = parse_float(value).unwrap_or(paint.opacity),
        "fill-opacity" => paint.fill_opacity = parse_float(value).unwrap_or(paint.fill_opacity),
        "stroke-opacity" => {
            paint.stroke_opacity = parse_float(value).unwrap_or(paint.stroke_opacity)
        }
        "stroke-dasharray" => paint.dash = parse_dasharray(value),
        "display" => {
            if value.trim() == "none" {
                paint.fill = None;
                paint.stroke = None;
                paint.fill_gradient = None;
                paint.stroke_gradient = None;
            }
        }
        _ => {}
    };
    for key in [
        "fill",
        "stroke",
        "stroke-width",
        "fill-rule",
        "opacity",
        "fill-opacity",
        "stroke-opacity",
        "stroke-dasharray",
        "display",
    ] {
        if let Some(value) = tag.attr(key) {
            apply(key, value);
        }
    }
    if let Some(style) = tag.attr("style") {
        for declaration in style.split(';') {
            if let Some((key, value)) = declaration.split_once(':') {
                apply(key.trim(), value.trim());
            }
        }
    }
}

fn parse_paint_with(value: &str, gradients: &HashMap<String, Gradient>) -> Option<Color32> {
    let value = value.trim();
    if value == "none" || value == "transparent" {
        return None;
    }
    if let Some(id) = url_id(value) {
        return Some(
            gradients
                .get(id)
                .and_then(|gradient| gradient.stops.first())
                .map(|stop| stop.color)
                .unwrap_or(Color32::from_gray(128)),
        );
    }
    if value == "currentColor" {
        return Some(Color32::BLACK);
    }
    parse_color(value)
}

fn parse_transform(value: &str) -> Transform {
    let mut result = Transform::default();
    let mut position = 0;
    let bytes = value.as_bytes();
    while position < bytes.len() {
        while position < bytes.len()
            && (bytes[position].is_ascii_whitespace() || bytes[position] == b',')
        {
            position += 1;
        }
        let start = position;
        while position < bytes.len()
            && (bytes[position].is_ascii_alphanumeric() || bytes[position] == b'-')
        {
            position += 1;
        }
        let name = &value[start..position];
        while position < bytes.len() && bytes[position] != b'(' {
            position += 1;
        }
        if position >= bytes.len() {
            break;
        }
        let close = value[position..].find(')').map(|offset| position + offset);
        let Some(close) = close else { break };
        let args: Vec<f32> = value[position + 1..close]
            .split(|character: char| character == ',' || character.is_ascii_whitespace())
            .filter(|part| !part.trim().is_empty())
            .filter_map(|part| part.trim().parse().ok())
            .collect();
        position = close + 1;
        let transform = match (name, args.as_slice()) {
            ("translate", [x]) => Transform::translate(*x, 0.0),
            ("translate", [x, y, ..]) => Transform::translate(*x, *y),
            ("scale", [s]) => Transform::scale(*s, *s),
            ("scale", [x, y, ..]) => Transform::scale(*x, *y),
            ("matrix", [a, b, c, d, e, f, ..]) => Transform {
                a: *a,
                b: *b,
                c: *c,
                d: *d,
                e: *e,
                f: *f,
            },
            ("rotate", [angle]) => {
                let radians = angle.to_radians();
                Transform {
                    a: radians.cos(),
                    b: radians.sin(),
                    c: -radians.sin(),
                    d: radians.cos(),
                    e: 0.0,
                    f: 0.0,
                }
            }
            ("rotate", [angle, cx, cy, ..]) => {
                let radians = angle.to_radians();
                let rotation = Transform {
                    a: radians.cos(),
                    b: radians.sin(),
                    c: -radians.sin(),
                    d: radians.cos(),
                    e: 0.0,
                    f: 0.0,
                };
                Transform::translate(*cx, *cy)
                    .then(rotation)
                    .then(Transform::translate(-*cx, -*cy))
            }
            _ => Transform::default(),
        };
        result = result.then(transform);
    }
    result
}

fn number(tag: &Tag, key: &str) -> Option<f32> {
    tag.attr(key).and_then(parse_length)
}

fn parse_view_box(value: &str) -> (f32, f32, f32, f32) {
    let parts: Vec<f32> = value
        .split(|character: char| character == ',' || character.is_ascii_whitespace())
        .filter(|part| !part.trim().is_empty())
        .filter_map(|part| part.trim().parse().ok())
        .collect();
    match parts.as_slice() {
        [x, y, width, height, ..] => (*x, *y, *width, *height),
        _ => (0.0, 0.0, 32.0, 32.0),
    }
}

fn rect_subpath(tag: &Tag, out: &mut Vec<SubPath>) {
    let x = number(tag, "x").unwrap_or(0.0);
    let y = number(tag, "y").unwrap_or(0.0);
    let width = number(tag, "width").unwrap_or(0.0);
    let height = number(tag, "height").unwrap_or(0.0);
    if width <= 0.0 || height <= 0.0 {
        return;
    }
    let rx = number(tag, "rx")
        .or_else(|| number(tag, "ry"))
        .unwrap_or(0.0)
        .min(width * 0.5);
    let ry = number(tag, "ry").unwrap_or(rx).min(height * 0.5);
    let mut points = Vec::new();
    if rx <= 0.0 || ry <= 0.0 {
        points.extend([
            Pos2::new(x, y),
            Pos2::new(x + width, y),
            Pos2::new(x + width, y + height),
            Pos2::new(x, y + height),
        ]);
    } else {
        let corners = [
            (x + width - rx, y + ry, -std::f32::consts::FRAC_PI_2),
            (x + width - rx, y + height - ry, 0.0),
            (x + rx, y + height - ry, std::f32::consts::FRAC_PI_2),
            (x + rx, y + ry, std::f32::consts::PI),
        ];
        for (cx, cy, start) in corners {
            for step in 0..=6 {
                let angle = start + std::f32::consts::FRAC_PI_2 * step as f32 / 6.0;
                points.push(Pos2::new(cx + rx * angle.cos(), cy + ry * angle.sin()));
            }
        }
    }
    out.push(SubPath {
        points,
        closed: true,
    });
}

fn ellipse_subpath(tag: &Tag, circle: bool, out: &mut Vec<SubPath>) {
    let cx = number(tag, "cx").unwrap_or(0.0);
    let cy = number(tag, "cy").unwrap_or(0.0);
    let rx = number(tag, "r").or_else(|| number(tag, "rx")).unwrap_or(0.0);
    let ry = if circle {
        rx
    } else {
        number(tag, "ry").unwrap_or(0.0)
    };
    if rx <= 0.0 || ry <= 0.0 {
        return;
    }
    let mut points = Vec::with_capacity(24);
    for step in 0..24 {
        let angle = std::f32::consts::TAU * step as f32 / 24.0;
        points.push(Pos2::new(cx + rx * angle.cos(), cy + ry * angle.sin()));
    }
    out.push(SubPath {
        points,
        closed: true,
    });
}

fn polygon_subpath(tag: &Tag, closed: bool, out: &mut Vec<SubPath>) {
    let Some(data) = tag.attr("points") else {
        return;
    };
    let mut points = Vec::new();
    let mut scanner = Numbers { text: data, position: 0 };
    while let Some(x) = scanner.number() {
        let Some(y) = scanner.number() else {
            break;
        };
        points.push(Pos2::new(x, y));
    }
    if points.len() >= 2 {
        out.push(SubPath { points, closed });
    }
}

// ---------------------------------------------------------------------------
// Path data
// ---------------------------------------------------------------------------

struct Numbers<'a> {
    text: &'a str,
    position: usize,
}

impl Numbers<'_> {
    fn skip(&mut self) {
        let bytes = self.text.as_bytes();
        while self.position < bytes.len()
            && (bytes[self.position].is_ascii_whitespace() || bytes[self.position] == b',')
        {
            self.position += 1;
        }
    }

    fn number(&mut self) -> Option<f32> {
        self.skip();
        let bytes = self.text.as_bytes();
        let start = self.position;
        if self.position < bytes.len() && matches!(bytes[self.position], b'+' | b'-') {
            self.position += 1;
        }
        let mut digits = false;
        while self.position < bytes.len() && bytes[self.position].is_ascii_digit() {
            self.position += 1;
            digits = true;
        }
        if self.position < bytes.len() && bytes[self.position] == b'.' {
            self.position += 1;
            while self.position < bytes.len() && bytes[self.position].is_ascii_digit() {
                self.position += 1;
                digits = true;
            }
        }
        if !digits {
            self.position = start;
            return None;
        }
        if self.position < bytes.len() && matches!(bytes[self.position], b'e' | b'E') {
            let save = self.position;
            self.position += 1;
            if self.position < bytes.len() && matches!(bytes[self.position], b'+' | b'-') {
                self.position += 1;
            }
            let mut exponent = false;
            while self.position < bytes.len() && bytes[self.position].is_ascii_digit() {
                self.position += 1;
                exponent = true;
            }
            if !exponent {
                self.position = save;
            }
        }
        self.text[start..self.position].parse().ok()
    }

    fn command(&mut self) -> Option<u8> {
        self.skip();
        let bytes = self.text.as_bytes();
        let byte = *bytes.get(self.position)?;
        if byte.is_ascii_alphabetic() {
            self.position += 1;
            Some(byte)
        } else {
            None
        }
    }
}

fn flatten_path(data: &str, out: &mut Vec<SubPath>) {
    let mut scanner = Numbers {
        text: data,
        position: 0,
    };
    let mut current = Pos2::ZERO;
    let mut start = Pos2::ZERO;
    let mut subpath = SubPath::default();
    let mut last_control: Option<Pos2> = None;
    let mut last_command = 0u8;

    let finish = |subpath: &mut SubPath, out: &mut Vec<SubPath>| {
        if subpath.points.len() >= 2 {
            out.push(std::mem::take(subpath));
        } else {
            subpath.points.clear();
        }
    };

    while let Some(mut command) = scanner.command() {
        // A command with no numbers (other than Z) is a no-op.
        if command == b'Z' || command == b'z' {
            if !subpath.points.is_empty() {
                subpath.closed = true;
                finish(&mut subpath, out);
            }
            current = start;
            last_command = command;
            continue;
        }
        loop {
            let relative = command.is_ascii_lowercase();
            let upper = command.to_ascii_uppercase();
            let base = if relative { current } else { Pos2::ZERO };
            match upper {
                b'M' => {
                    let (Some(x), Some(y)) = (scanner.number(), scanner.number()) else {
                        return;
                    };
                    let point = Pos2::new(base.x + x, base.y + y);
                    finish(&mut subpath, out);
                    current = point;
                    start = point;
                    subpath.points.push(point);
                    last_control = None;
                    // Implicit line-to for further coordinate pairs.
                    command = if relative { b'l' } else { b'L' };
                    // Continue with the next pair as a line.
                    let before = scanner.position;
                    if scanner.number().is_none() {
                        scanner.position = before;
                        break;
                    }
                    scanner.position = before;
                    continue;
                }
                b'L' => {
                    let (Some(x), Some(y)) = (scanner.number(), scanner.number()) else {
                        break;
                    };
                    let point = Pos2::new(base.x + x, base.y + y);
                    subpath.points.push(point);
                    current = point;
                    last_control = Some(current);
                }
                b'H' => {
                    let Some(x) = scanner.number() else { break };
                    current.x = base.x + x;
                    subpath.points.push(current);
                    last_control = Some(current);
                }
                b'V' => {
                    let Some(y) = scanner.number() else { break };
                    current.y = base.y + y;
                    subpath.points.push(current);
                    last_control = Some(current);
                }
                b'C' => {
                    let (Some(x1), Some(y1), Some(x2), Some(y2), Some(x), Some(y)) = (
                        scanner.number(),
                        scanner.number(),
                        scanner.number(),
                        scanner.number(),
                        scanner.number(),
                        scanner.number(),
                    ) else {
                        return;
                    };
                    let c1 = Pos2::new(base.x + x1, base.y + y1);
                    let c2 = Pos2::new(base.x + x2, base.y + y2);
                    let end = Pos2::new(base.x + x, base.y + y);
                    flatten_cubic(&mut subpath.points, current, c1, c2, end);
                    current = end;
                    last_control = Some(c2);
                }
                b'S' => {
                    let (Some(x2), Some(y2), Some(x), Some(y)) = (
                        scanner.number(),
                        scanner.number(),
                        scanner.number(),
                        scanner.number(),
                    ) else {
                        return;
                    };
                    let c1 = match last_control {
                        Some(control) if matches!(last_command.to_ascii_uppercase(), b'C' | b'S') => {
                            Pos2::new(2.0 * current.x - control.x, 2.0 * current.y - control.y)
                        }
                        _ => current,
                    };
                    let c2 = Pos2::new(base.x + x2, base.y + y2);
                    let end = Pos2::new(base.x + x, base.y + y);
                    flatten_cubic(&mut subpath.points, current, c1, c2, end);
                    current = end;
                    last_control = Some(c2);
                }
                b'Q' => {
                    let (Some(x1), Some(y1), Some(x), Some(y)) = (
                        scanner.number(),
                        scanner.number(),
                        scanner.number(),
                        scanner.number(),
                    ) else {
                        return;
                    };
                    let control = Pos2::new(base.x + x1, base.y + y1);
                    let end = Pos2::new(base.x + x, base.y + y);
                    flatten_quad(&mut subpath.points, current, control, end);
                    current = end;
                    last_control = Some(control);
                }
                b'T' => {
                    let (Some(x), Some(y)) = (scanner.number(), scanner.number()) else {
                        return;
                    };
                    let control = match last_control {
                        Some(control) if matches!(last_command.to_ascii_uppercase(), b'Q' | b'T') => {
                            Pos2::new(2.0 * current.x - control.x, 2.0 * current.y - control.y)
                        }
                        _ => current,
                    };
                    let end = Pos2::new(base.x + x, base.y + y);
                    flatten_quad(&mut subpath.points, current, control, end);
                    current = end;
                    last_control = Some(control);
                }
                b'A' => {
                    let (Some(rx), Some(ry), Some(rotation), Some(large), Some(sweep), Some(x), Some(y)) = (
                        scanner.number(),
                        scanner.number(),
                        scanner.number(),
                        scanner.number(),
                        scanner.number(),
                        scanner.number(),
                        scanner.number(),
                    ) else {
                        return;
                    };
                    let end = Pos2::new(base.x + x, base.y + y);
                    flatten_arc(
                        &mut subpath.points,
                        current,
                        end,
                        rx,
                        ry,
                        rotation,
                        large != 0.0,
                        sweep != 0.0,
                    );
                    current = end;
                    last_control = Some(current);
                }
                _ => return,
            }
            last_command = practice_command(command);
            let before = scanner.position;
            if scanner.number().is_none() {
                scanner.position = before;
                break;
            }
            scanner.position = before;
            // The next coordinate set repeats the same command.
        }
    }
    finish(&mut subpath, out);
}

fn practice_command(command: u8) -> u8 {
    command
}

fn flatten_cubic(out: &mut Vec<Pos2>, start: Pos2, c1: Pos2, c2: Pos2, end: Pos2) {
    let length = start.distance(c1) + c1.distance(c2) + c2.distance(end);
    let steps = ((length / 0.5) as usize).clamp(6, 40);
    for step in 1..=steps {
        let t = step as f32 / steps as f32;
        let inv = 1.0 - t;
        out.push(Pos2::new(
            inv * inv * inv * start.x
                + 3.0 * inv * inv * t * c1.x
                + 3.0 * inv * t * t * c2.x
                + t * t * t * end.x,
            inv * inv * inv * start.y
                + 3.0 * inv * inv * t * c1.y
                + 3.0 * inv * t * t * c2.y
                + t * t * t * end.y,
        ));
    }
}

fn flatten_quad(out: &mut Vec<Pos2>, start: Pos2, control: Pos2, end: Pos2) {
    let length = start.distance(control) + control.distance(end);
    let steps = ((length / 0.5) as usize).clamp(6, 32);
    for step in 1..=steps {
        let t = step as f32 / steps as f32;
        let inv = 1.0 - t;
        out.push(Pos2::new(
            inv * inv * start.x + 2.0 * inv * t * control.x + t * t * end.x,
            inv * inv * start.y + 2.0 * inv * t * control.y + t * t * end.y,
        ));
    }
}

/// SVG endpoint-to-centre arc conversion (implementation notes F.6.5).
fn flatten_arc(
    out: &mut Vec<Pos2>,
    start: Pos2,
    end: Pos2,
    rx: f32,
    ry: f32,
    rotation_degrees: f32,
    large: bool,
    sweep: bool,
) {
    let mut rx = rx.abs();
    let mut ry = ry.abs();
    if rx < 1e-6 || ry < 1e-6 || start.distance(end) < 1e-6 {
        out.push(end);
        return;
    }
    let rotation = rotation_degrees.to_radians();
    let (sin, cos) = rotation.sin_cos();
    let dx = (start.x - end.x) * 0.5;
    let dy = (start.y - end.y) * 0.5;
    let x1 = cos * dx + sin * dy;
    let y1 = -sin * dx + cos * dy;
    let lambda = (x1 * x1) / (rx * rx) + (y1 * y1) / (ry * ry);
    if lambda > 1.0 {
        let scale = lambda.sqrt();
        rx *= scale;
        ry *= scale;
    }
    let sign = if large == sweep { -1.0 } else { 1.0 };
    let numerator = (rx * rx * ry * ry - rx * rx * y1 * y1 - ry * ry * x1 * x1).max(0.0);
    let denominator = rx * rx * y1 * y1 + ry * ry * x1 * x1;
    let coefficient = if denominator <= 0.0 {
        0.0
    } else {
        sign * (numerator / denominator).sqrt()
    };
    let cx1 = coefficient * rx * y1 / ry;
    let cy1 = -coefficient * ry * x1 / rx;
    let cx = cos * cx1 - sin * cy1 + (start.x + end.x) * 0.5;
    let cy = sin * cx1 + cos * cy1 + (start.y + end.y) * 0.5;
    let angle = |ux: f32, uy: f32, vx: f32, vy: f32| {
        let cross = ux * vy - uy * vx;
        let dot = ux * vx + uy * vy;
        cross.atan2(dot)
    };
    let ux = (x1 - cx1) / rx;
    let uy = (y1 - cy1) / ry;
    let vx = (-x1 - cx1) / rx;
    let vy = (-y1 - cy1) / ry;
    let start_angle = angle(1.0, 0.0, ux, uy);
    let mut sweep_angle = angle(ux, uy, vx, vy);
    if !sweep && sweep_angle > 0.0 {
        sweep_angle -= std::f32::consts::TAU;
    } else if sweep && sweep_angle < 0.0 {
        sweep_angle += std::f32::consts::TAU;
    }
    let steps = ((sweep_angle.abs() / (std::f32::consts::PI / 12.0)) as usize).clamp(4, 64);
    for step in 1..=steps {
        let theta = start_angle + sweep_angle * step as f32 / steps as f32;
        let (sin_theta, cos_theta) = theta.sin_cos();
        out.push(Pos2::new(
            cx + rx * cos_theta * cos - ry * sin_theta * sin,
            cy + rx * cos_theta * sin + ry * sin_theta * cos,
        ));
    }
}

// ---------------------------------------------------------------------------
// Tag scanner
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct Tag {
    name: String,
    attributes: Vec<(String, String)>,
    closing: bool,
    self_closing: bool,
}

impl Tag {
    fn attr(&self, name: &str) -> Option<&str> {
        self.attributes
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }
}

struct Parser<'a> {
    text: &'a str,
    position: usize,
    /// Byte offset of the tag most recently returned by [`Parser::next_tag`].
    last_tag_start: usize,
}

impl Parser<'_> {
    fn next_tag(&mut self) -> Option<Tag> {
        let bytes = self.text.as_bytes();
        while self.position < bytes.len() {
            let open = self.text[self.position..].find('<')? + self.position;
            self.position = open;
            if self.text[open..].starts_with("<!--") {
                let end = self.text[open + 4..].find("-->")? + open + 7;
                self.position = end;
                continue;
            }
            if self.text[open..].starts_with("<![CDATA[") {
                let end = self.text[open + 9..].find("]]>")? + open + 12;
                self.position = end;
                continue;
            }
            if self.text[open..].starts_with("<?") || self.text[open..].starts_with("<!") {
                let end = self.text[open..].find('>')? + open + 1;
                self.position = end;
                continue;
            }
            self.last_tag_start = open;
            return self.parse_tag(open);
        }
        None
    }

    fn parse_tag(&mut self, open: usize) -> Option<Tag> {
        let bytes = self.text.as_bytes();
        let mut index = open + 1;
        let closing = bytes.get(index) == Some(&b'/');
        if closing {
            index += 1;
        }
        let name_start = index;
        while index < bytes.len()
            && !bytes[index].is_ascii_whitespace()
            && !matches!(bytes[index], b'>' | b'/')
        {
            index += 1;
        }
        let name = self.text[name_start..index].to_string();
        let mut attributes = Vec::new();
        let mut self_closing = false;
        loop {
            while index < bytes.len() && bytes[index].is_ascii_whitespace() {
                index += 1;
            }
            let Some(&byte) = bytes.get(index) else {
                break;
            };
            if byte == b'>' {
                index += 1;
                break;
            }
            if byte == b'/' {
                self_closing = true;
                index += 1;
                continue;
            }
            let key_start = index;
            while index < bytes.len()
                && !bytes[index].is_ascii_whitespace()
                && !matches!(bytes[index], b'=' | b'>' | b'/')
            {
                index += 1;
            }
            let key = self.text[key_start..index].to_string();
            while index < bytes.len() && bytes[index].is_ascii_whitespace() {
                index += 1;
            }
            if bytes.get(index) != Some(&b'=') {
                if !key.is_empty() {
                    attributes.push((key, String::new()));
                }
                continue;
            }
            index += 1;
            while index < bytes.len() && bytes[index].is_ascii_whitespace() {
                index += 1;
            }
            let Some(&quote) = bytes.get(index) else {
                break;
            };
            let value = if quote == b'"' || quote == b'\'' {
                index += 1;
                let value_start = index;
                while index < bytes.len() && bytes[index] != quote {
                    index += 1;
                }
                let value = self.text[value_start..index].to_string();
                index += 1;
                value
            } else {
                let value_start = index;
                while index < bytes.len()
                    && !bytes[index].is_ascii_whitespace()
                    && bytes[index] != b'>'
                {
                    index += 1;
                }
                self.text[value_start..index].to_string()
            };
            attributes.push((key, value));
        }
        self.position = index;
        Some(Tag {
            name,
            attributes,
            closing,
            self_closing,
        })
    }
}

/// Parses an SVG length into CSS pixels. Unitless values and `px` are already
/// pixels; physical units use the CSS 96 dpi reference (1 in = 96 px).
fn parse_length(value: &str) -> Option<f32> {
    let value = value.trim();
    let number_len = value
        .chars()
        .take_while(|character| {
            character.is_ascii_digit()
                || matches!(character, '.' | '-' | '+' | 'e' | 'E')
        })
        .map(char::len_utf8)
        .sum::<usize>();
    let number: f32 = value[..number_len].parse().ok()?;
    let unit = value[number_len..].trim().to_ascii_lowercase();
    let factor = match unit.as_str() {
        "" | "px" => 1.0,
        "mm" => 96.0 / 25.4,
        "cm" => 96.0 / 2.54,
        "in" => 96.0,
        "pt" => 96.0 / 72.0,
        "pc" => 16.0,
        // Unknown units (%, em, ...) keep the old unitless interpretation.
        _ => 1.0,
    };
    Some(number * factor)
}

fn parse_float(value: &str) -> Option<f32> {
    value.trim().parse().ok()
}

/// Parses `stroke-dasharray`: comma and/or space separated lengths. `none`,
/// an empty list and an all-zero list mean a solid line; an odd list is
/// repeated, as the SVG specification requires.
fn parse_dasharray(value: &str) -> Option<Vec<f32>> {
    let value = value.trim();
    if value.is_empty() || value.eq_ignore_ascii_case("none") {
        return None;
    }
    let mut lengths: Vec<f32> = value
        .split(|character: char| character == ',' || character.is_whitespace())
        .filter(|part| !part.is_empty())
        .filter_map(|part| part.parse().ok())
        .filter(|length| *length >= 0.0)
        .collect();
    if lengths.is_empty() || lengths.iter().all(|length| *length == 0.0) {
        return None;
    }
    if lengths.len() % 2 == 1 {
        let repeated = lengths.clone();
        lengths.extend(repeated);
    }
    Some(lengths)
}

/// Splits a polyline into the "on" runs of a dash pattern (already scaled to
/// the polyline's units). Zero-length entries are skipped, and an open run is
/// only returned when it has at least two points.
fn dash_runs(points: &[Pos2], pattern: &[f32]) -> Vec<Vec<Pos2>> {
    if pattern.is_empty()
        || pattern.iter().all(|length| *length <= 1e-6)
        || points.len() < 2
    {
        return vec![points.to_vec()];
    }
    let mut runs = Vec::new();
    let mut index = 0usize;
    let mut remaining = pattern[0];
    let mut on = true;
    let mut current = vec![points[0]];
    for window in points.windows(2) {
        let (mut from, to) = (window[0], window[1]);
        let mut length = from.distance(to);
        while length > 1e-6 {
            if remaining <= 1e-6 {
                index = (index + 1) % pattern.len();
                remaining = pattern[index];
                on = !on;
                if on {
                    current.push(from);
                } else if current.len() >= 2 {
                    runs.push(std::mem::take(&mut current));
                } else {
                    current.clear();
                }
                continue;
            }
            let step = remaining.min(length);
            let next = from + (to - from) * (step / length);
            if on {
                current.push(next);
            }
            from = next;
            length -= step;
            remaining -= step;
        }
    }
    if on && current.len() >= 2 {
        runs.push(current);
    }
    runs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flattens_lines_and_close() {
        let mut paths = Vec::new();
        flatten_path("M0 0 L10 0 L10 10 Z", &mut paths);
        assert_eq!(paths.len(), 1);
        assert_eq!(paths[0].points.len(), 3);
        assert!(paths[0].closed);
    }

    #[test]
    fn relative_commands_continue_from_the_current_point() {
        let mut paths = Vec::new();
        flatten_path("m 2 2 l 4 0 l 0 4 z", &mut paths);
        assert_eq!(paths.len(), 1);
        assert_eq!(paths[0].points[0], Pos2::new(2.0, 2.0));
        assert_eq!(paths[0].points[1], Pos2::new(6.0, 2.0));
        assert_eq!(paths[0].points[2], Pos2::new(6.0, 6.0));
    }

    #[test]
    fn curves_and_arcs_are_sampled() {
        let mut paths = Vec::new();
        flatten_path("M0 0 C2 0 8 10 10 10", &mut paths);
        assert!(paths[0].points.len() > 8);
        assert!(paths[0].points.last().unwrap().distance(Pos2::new(10.0, 10.0)) < 0.01);
        let mut arcs = Vec::new();
        flatten_path("M0 0 A5 5 0 0 1 10 0", &mut arcs);
        assert!(arcs[0].points.len() > 4);
        assert!(arcs[0].points.last().unwrap().distance(Pos2::new(10.0, 0.0)) < 0.01);
    }

    #[test]
    fn parses_transforms_in_order() {
        let transform = parse_transform("translate(2,3) scale(2)");
        let point = transform.apply(Pos2::new(1.0, 1.0));
        assert!((point.x - 4.0).abs() < 1e-5);
        assert!((point.y - 5.0).abs() < 1e-5);
    }

    #[test]
    fn dasharray_is_kept_on_the_stroke() {
        let shape = parse(
            r##"<svg width="32" height="32">
                 <path d="M0 10 L32 10" fill="none" stroke="#000" stroke-dasharray="4,2"/>
               </svg>"##,
        )
        .expect("parses");
        assert_eq!(shape.strokes.len(), 1);
        assert_eq!(shape.strokes[0].dash, Some(vec![4.0, 2.0]));

        // `none` and an all-zero list stay solid; an odd list is repeated.
        assert_eq!(parse_dasharray("none"), None);
        assert_eq!(parse_dasharray("0, 0"), None);
        assert_eq!(parse_dasharray("4"), Some(vec![4.0, 4.0]));
    }

    #[test]
    fn dash_runs_split_a_line_into_on_segments() {
        let line = [Pos2::new(0.0, 0.0), Pos2::new(10.0, 0.0)];
        let runs = dash_runs(&line, &[4.0, 2.0]);
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0], [Pos2::new(0.0, 0.0), Pos2::new(4.0, 0.0)]);
        assert_eq!(runs[1], [Pos2::new(6.0, 0.0), Pos2::new(10.0, 0.0)]);
        // A zero-length first entry means the line starts with a gap.
        let runs = dash_runs(&line, &[0.0, 1.0, 4.0, 1.0]);
        assert_eq!(runs[0][0], Pos2::new(1.0, 0.0));
    }

    #[test]
    fn renders_a_solid_rect_and_an_inherited_stroke() {
        let shape = parse(
            r##"<svg width="16" height="16" viewBox="0 0 16 16">
                 <g fill="#ff0000" stroke="#000000" stroke-width="2">
                   <rect x="2" y="2" width="12" height="12"/>
                 </g>
               </svg>"##,
        )
        .expect("parses");
        assert!(!shape.mesh.is_empty());
        assert_eq!(shape.strokes.len(), 1);
        assert_eq!(shape.strokes[0].color, Color32::BLACK);
        // 12 units of a 16 unit viewBox scale to 32/16 = 2, so the stroke is 4 units.
        assert!((shape.strokes[0].width - 4.0).abs() < 1e-5);
    }

    #[test]
    fn a_gradient_falls_back_to_its_first_stop() {
        let shape = parse(
            r##"<svg width="16" height="16" viewBox="0 0 16 16">
                 <defs><linearGradient id="g"><stop offset="0" stop-color="#00ff00"/></linearGradient></defs>
                 <rect x="0" y="0" width="16" height="16" fill="url(#g)"/>
               </svg>"##,
        )
        .expect("parses");
        assert!(!shape.mesh.is_empty());
        assert!(
            shape
                .mesh
                .vertices
                .iter()
                .all(|vertex| vertex.color.g() > vertex.color.r())
        );
    }

    #[test]
    fn use_instances_are_rendered_at_their_offset() {
        let shape = parse(
            r##"<svg width="16" height="16" viewBox="0 0 16 16">
                 <defs><rect id="square" x="0" y="0" width="4" height="4" fill="#00ff00"/></defs>
                 <use href="#square" x="8" y="8"/>
               </svg>"##,
        )
        .expect("parses");
        assert!(!shape.mesh.is_empty());
        assert!(
            shape
                .mesh
                .vertices
                .iter()
                .any(|vertex| vertex.pos.x >= 15.5 && vertex.pos.y >= 15.5),
            "the used square lands at 8..12 in the viewBox"
        );
    }

    #[test]
    fn chained_use_instances_follow_their_referrer() {
        let shape = parse(
            r##"<svg width="16" height="16" viewBox="0 0 16 16">
                 <defs><rect id="square" width="2" height="2" fill="#ff0000"/>
                        <use id="first" href="#square" x="4"/></defs>
                 <use href="#first" x="8"/>
               </svg>"##,
        )
        .expect("parses");
        assert!(shape.mesh.vertices.iter().any(|vertex| vertex.pos.x >= 23.5));
    }

    #[test]
    fn clip_paths_cut_the_fill() {
        let shape = parse(
            r##"<svg width="16" height="16" viewBox="0 0 16 16">
                 <defs><clipPath id="half"><rect x="0" y="0" width="8" height="16"/></clipPath></defs>
                 <rect x="0" y="0" width="16" height="16" fill="#ff0000" clip-path="url(#half)"/>
               </svg>"##,
        )
        .expect("parses");
        assert!(!shape.mesh.is_empty());
        assert!(
            shape.mesh.vertices.iter().all(|vertex| vertex.pos.x <= 16.1),
            "the clip keeps the fill in the left half of the canvas"
        );
    }

    #[test]
    fn text_and_tspans_become_text_runs() {
        let shape = parse(
            r##"<svg width="16" height="16" viewBox="0 0 16 16">
                 <text x="2" y="8" style="font-size:4px;fill:#0000ff">
                   <tspan x="3" y="9">Hi</tspan>
                 </text>
               </svg>"##,
        )
        .expect("parses");
        assert_eq!(shape.texts.len(), 1);
        assert_eq!(shape.texts[0].text, "Hi");
        assert!((shape.texts[0].size - 8.0).abs() < 0.01);
        assert_eq!(shape.texts[0].color, Color32::BLUE);
        assert!((shape.texts[0].position.x - 6.0).abs() < 0.01);
    }

    #[test]
    fn gaussian_blur_filters_soften_their_element() {
        let source = r##"<svg width="16" height="16" viewBox="0 0 16 16">
                 <defs><filter id="soft"><feGaussianBlur stdDeviation="1"/></filter></defs>
                 <rect x="2" y="2" width="12" height="12" fill="#ff0000" FILTER/>
               </svg>"##;
        let plain = parse(&source.replace(" FILTER", "")).unwrap();
        let blurred = parse(&source.replace("FILTER", "filter=\"url(#soft)\"")).unwrap();
        assert!(
            blurred.mesh.vertices.len() >= plain.mesh.vertices.len() * 8,
            "blurring composites several offset copies"
        );
        assert!(
            blurred
                .mesh
                .vertices
                .iter()
                .any(|vertex| vertex.color.a() < 255)
        );
    }

    #[test]
    fn icon_geometry_stays_inside_the_canvas() {
        for icon in [
            "presets/misc/contact.svg",
            "presets/sightseeing/viewpoint.svg",
            "presets/leisure/bench.svg",
            // Every bundled icon that declares a physical unit must still fit
            // the canvas after the unit is converted to CSS pixels.
            "presets/shop/kiosk.svg",
            "presets/shop/florist.svg",
            "presets/sport/volleyball.svg",
            "presets/landmark/heap.svg",
            "presets/landuse/flowerbed.svg",
            "presets/barrier/swing_gate.svg",
            "presets/barrier/lift_gate.svg",
            "presets/leisure/bird_hide.svg",
        ] {
            let shape = load(icon).unwrap_or_else(|| panic!("{icon} resolves"));
            for vertex in &shape.mesh.vertices {
                assert!(
                    vertex.pos.x >= -1.0
                        && vertex.pos.y >= -1.0
                        && vertex.pos.x <= CANVAS + 1.0
                        && vertex.pos.y <= CANVAS + 1.0,
                    "{icon} vertex escaped the canvas: {:?}",
                    vertex.pos
                );
            }
            for stroke in &shape.strokes {
                for point in &stroke.points {
                    assert!(
                        point.x >= -1.0
                            && point.y >= -1.0
                            && point.x <= CANVAS + 1.0
                            && point.y <= CANVAS + 1.0,
                        "{icon} stroke escaped the canvas: {point:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn length_units_convert_to_css_pixels() {
        for (value, expected) in [
            ("16", 16.0),
            ("16px", 16.0),
            (" 12.5px ", 12.5),
            ("1in", 96.0),
            ("25.4mm", 96.0),
            ("2.54cm", 96.0),
            ("72pt", 96.0),
            ("6pc", 96.0),
        ] {
            let got = parse_length(value).unwrap();
            assert!(
                (got - expected).abs() < 1e-3,
                "{value:?} parsed as {got}, expected {expected}"
            );
        }
        assert_eq!(parse_length("not a length"), None);
    }

    #[test]
    fn an_icon_without_a_view_box_and_physical_units_fits_the_canvas() {
        // kiosk.svg declares its size in millimetres and has no viewBox, so
        // its viewport must be the millimetre size converted to CSS pixels
        // (~745.9 x 922.9), not the bare numbers 197 x 244.
        let shape = load("presets/shop/kiosk.svg").expect("kiosk resolves");
        let mm = 96.0 / 25.4;
        assert!((shape.natural_width - 197.38622 * mm).abs() < 0.1);
        assert!((shape.natural_height - 244.17607 * mm).abs() < 0.1);
        assert!(!shape.is_empty(), "kiosk has no geometry");
        for vertex in &shape.mesh.vertices {
            assert!(
                vertex.pos.x >= -0.5
                    && vertex.pos.y >= -0.5
                    && vertex.pos.x <= CANVAS + 0.5
                    && vertex.pos.y <= CANVAS + 0.5,
                "kiosk vertex escaped the canvas: {:?}",
                vertex.pos
            );
        }
        for stroke in &shape.strokes {
            for point in &stroke.points {
                assert!(
                    point.x >= -0.5
                        && point.y >= -0.5
                        && point.x <= CANVAS + 0.5
                        && point.y <= CANVAS + 0.5,
                    "kiosk stroke escaped the canvas: {point:?}"
                );
            }
        }
    }

    #[test]
    fn loads_a_bundled_icon_from_the_style_images() {
        let shape = load("presets/misc/contact.svg").expect("contact icon resolves");
        assert!(!shape.is_empty());
    }

    /// SVGs that parse to no drawable geometry. Empty documents are allowed
    /// only when named here with the reason, so a newly broken file fails.
    const INTENTIONALLY_EMPTY_SVGS: &[&str] = &[];

    #[test]
    fn the_embedded_table_is_sorted_and_counted() {
        assert_eq!(EMBEDDED_IMAGE_COUNT, EMBEDDED_IMAGES.len());
        assert!(
            EMBEDDED_IMAGE_COUNT > 1_000,
            "the whole resources/images tree is embedded, got {EMBEDDED_IMAGE_COUNT}"
        );
        let mut previous = "";
        for (name, bytes) in EMBEDDED_IMAGES {
            assert!(!name.is_empty(), "an embedded image has an empty name");
            assert!(!bytes.is_empty(), "{name} is embedded with no bytes");
            assert!(previous < *name, "the table is not sorted: {previous:?} then {name:?}");
            previous = name;
        }
        assert!(
            EMBEDDED_IMAGES.iter().any(|(name, _)| *name == "cursor/normal.svg"),
            "the map cursor artwork is embedded"
        );
    }

    #[test]
    fn every_embedded_svg_parses_once() {
        let mut svgs = 0usize;
        let mut drawable = 0usize;
        let mut empty = Vec::new();
        let mut broken = Vec::new();
        for (name, bytes) in EMBEDDED_IMAGES {
            if !name.ends_with(".svg") {
                continue;
            }
            svgs += 1;
            let Ok(text) = std::str::from_utf8(bytes) else {
                broken.push(*name);
                continue;
            };
            match parse(text) {
                Some(shape) if !shape.is_empty() => drawable += 1,
                Some(_) => empty.push(*name),
                None => broken.push(*name),
            }
        }
        println!(
            "embedded SVG self-test: {svgs} parsed, {drawable} drawable, {} empty, {} broken",
            empty.len(),
            broken.len()
        );
        println!("empty embedded SVGs: {empty:?}");
        assert!(
            broken.is_empty(),
            "embedded SVGs that do not parse into a document: {broken:?}"
        );
        assert_eq!(
            empty, INTENTIONALLY_EMPTY_SVGS,
            "unexpected empty embedded SVGs (add each with a reason)"
        );
    }

    #[test]
    fn embedded_names_resolve_across_style_spellings() {
        let exact = embedded_bytes("cursor/normal.svg").expect("cursor/normal.svg is embedded");
        for spelling in [
            "  \"cursor/normal.svg\"  ",
            "images/cursor/normal.svg",
            "/home/someone/josm/resources/images/cursor/normal.svg",
            "cursor\\normal.svg",
        ] {
            assert_eq!(
                embedded_bytes(spelling),
                Some(exact),
                "{spelling:?} should resolve to cursor/normal.svg"
            );
        }
        assert_eq!(embedded_bytes("not/a/real/icon.svg"), None);
    }

    #[test]
    fn describe_reports_where_an_icon_resolves_or_what_was_tried() {
        let report = describe("cursor/normal.svg").expect("the cursor artwork resolves");
        assert!(
            report.starts_with("file:") || report.starts_with("embedded:"),
            "{report}"
        );
        let missing = describe("not/a/real/icon.svg").expect_err("unknown icon");
        assert!(missing.contains("embedded table"), "{missing}");
    }

    #[test]
    fn bundled_icons_using_use_clip_paths_and_text_render() {
        for icon in [
            "presets/barrier/lift_gate.svg",
            "presets/landmark/windpump.svg",
            "presets/shop/hardware.svg",
            "presets/sport/ice_skating.svg",
        ] {
            let shape = load(icon).unwrap_or_else(|| panic!("{icon} resolves"));
            assert!(!shape.is_empty(), "{icon} has no geometry");
        }
        let totem = load("presets/leisure/totem.svg").expect("totem resolves");
        assert!(
            totem.texts.iter().any(|text| text.text == "Store"),
            "the totem's text label is kept"
        );
    }

    /// Every painted position of a shape, for viewport audits.
    fn geometry_positions(shape: &IconShape) -> Vec<Pos2> {
        let mut positions: Vec<Pos2> = shape.mesh.vertices.iter().map(|vertex| vertex.pos).collect();
        for stroke in &shape.strokes {
            positions.extend(stroke.points.iter().copied());
        }
        positions.extend(shape.texts.iter().map(|text| text.position));
        positions
    }

    #[test]
    fn the_root_viewport_clips_geometry_outside_the_view_box() {
        let shape = parse(
            r##"<svg width="10" height="10" viewBox="0 0 10 10">
                 <rect x="1" y="1" width="4" height="4" fill="#00ff00"/>
                 <rect x="100" y="100" width="4" height="4" fill="#ff0000"/>
               </svg>"##,
        )
        .expect("parses");
        assert!(!shape.mesh.is_empty(), "the in-bounds rect is kept");
        // A 10 unit viewBox becomes the full 32 unit canvas.
        assert!(
            geometry_positions(&shape)
                .iter()
                .all(|position| position.x >= -0.1 && position.x <= 32.1
                    && position.y >= -0.1 && position.y <= 32.1),
            "the far-out rect is clipped away"
        );
        assert!(
            shape.mesh.vertices.iter().all(|vertex| vertex.pos.x < 17.0),
            "only the in-bounds rect remains"
        );
    }

    #[test]
    fn a_partially_overflowing_shape_is_clipped_to_the_viewport() {
        let shape = parse(
            r##"<svg width="10" height="10" viewBox="0 0 10 10">
                 <rect x="8" y="2" width="4" height="4" fill="#00ff00"/>
               </svg>"##,
        )
        .expect("parses");
        assert!(!shape.mesh.is_empty());
        let max_x = shape
            .mesh
            .vertices
            .iter()
            .map(|vertex| vertex.pos.x)
            .fold(f32::NEG_INFINITY, f32::max);
        assert!(
            (max_x - CANVAS).abs() < 0.1,
            "the overflow is cut at the canvas edge, got {max_x}"
        );
        assert!(
            shape
                .mesh
                .vertices
                .iter()
                .all(|vertex| vertex.pos.x <= CANVAS + 0.1),
            "no vertex crosses the viewport"
        );
    }

    #[test]
    fn text_and_strokes_outside_the_viewport_are_dropped_or_clipped() {
        let shape = parse(
            r##"<svg width="10" height="10" viewBox="0 0 10 10">
                 <text x="100" y="100" font-size="4">gone</text>
                 <path d="M 100 100 L 110 110" fill="none" stroke="#ff0000" stroke-width="1"/>
                 <path d="M 5 5 L 20 5" fill="none" stroke="#0000ff" stroke-width="1"/>
               </svg>"##,
        )
        .expect("parses");
        assert!(shape.texts.is_empty(), "text outside the viewport is dropped");
        assert_eq!(shape.strokes.len(), 1, "the far-out stroke is dropped");
        let stroke = &shape.strokes[0];
        assert!(
            stroke.points.iter().all(|point| point.x <= CANVAS + 0.1),
            "the crossing stroke stops at the viewport edge: {:?}",
            stroke.points
        );
        assert!(
            stroke.points.last().expect("points").x > CANVAS - 1.0,
            "the crossing stroke reaches the edge"
        );
    }

    #[test]
    fn milestone_icon_stays_inside_its_viewport() {
        // The highway milestone declares viewBox 0 0 10 16 but carries stray
        // Inkscape shapes around x=657..667, y=1187..1199 (a huge red "0").
        let text = std::str::from_utf8(
            embedded_bytes("presets/vehicle/milestone.svg").expect("milestone is embedded"),
        )
        .expect("utf8");
        let (unclipped, viewport) = render_document(text).expect("parses");
        assert!(
            (viewport.min.x - 6.0).abs() < 0.01
                && (viewport.max.x - 26.0).abs() < 0.01
                && (viewport.min.y - 0.0).abs() < 0.01
                && (viewport.max.y - CANVAS).abs() < 0.01,
            "a 10x16 viewBox is letterboxed horizontally: {viewport:?}"
        );
        assert!(
            geometry_positions(&unclipped)
                .iter()
                .any(|position| !viewport.contains(*position)),
            "the unclipped rendering does escape the viewport (the bug)"
        );
        let shape = load("presets/vehicle/milestone.svg").expect("milestone resolves");
        assert!(!shape.is_empty(), "the milestone still draws its post");
        for position in geometry_positions(&shape) {
            assert!(
                viewport.expand(0.5).contains(position),
                "milestone geometry escaped its viewport: {position:?}"
            );
        }
    }

    #[test]
    fn every_embedded_svg_stays_inside_its_viewport() {
        let mut outliers = Vec::new();
        for (name, bytes) in EMBEDDED_IMAGES {
            if !name.ends_with(".svg") {
                continue;
            }
            let Ok(text) = std::str::from_utf8(bytes) else {
                continue;
            };
            let Some((unclipped, viewport)) = render_document(text) else {
                continue;
            };
            let escapes: Vec<Pos2> = geometry_positions(&unclipped)
                .into_iter()
                .filter(|position| !viewport.expand(0.5).contains(*position))
                .collect();
            if !escapes.is_empty() {
                let worst = escapes
                    .iter()
                    .map(|position| position.distance(viewport.center()))
                    .fold(0.0_f32, f32::max);
                outliers.push((*name, escapes.len(), worst));
            }
        }
        // Informative even when green: these are the icons whose stray
        // geometry the viewport clip removes.
        println!("SVGs with geometry outside their viewBox: {outliers:?}");
        for (name, count, worst) in &outliers {
            let text = std::str::from_utf8(embedded_bytes(name).expect("embedded")).expect("utf8");
            let shape = parse(text).expect("parses");
            let viewport = render_document(text).expect("parses").1;
            for position in geometry_positions(&shape) {
                assert!(
                    viewport.expand(0.5).contains(position),
                    "{name}: {count} escaping points (worst {worst:.1}) and clipping left {position:?} outside {viewport:?}"
                );
            }
        }
    }
    #[test]
    fn gradients_interpolate_between_their_stops() {
        let shape = parse(
            r##"<svg width="16" height="16" viewBox="0 0 16 16">
                 <defs><linearGradient id="g"><stop offset="0" stop-color="#ff0000"/><stop offset="1" stop-color="#0000ff"/></linearGradient></defs>
                 <rect x="0" y="0" width="16" height="16" fill="url(#g)"/>
               </svg>"##,
        )
        .expect("parses");
        assert!(!shape.mesh.is_empty());
        let mean_red = |left: bool| {
            let (mut sum, mut count) = (0.0_f32, 0.0_f32);
            for vertex in &shape.mesh.vertices {
                if (vertex.pos.x < CANVAS * 0.5) == left {
                    sum += f32::from(vertex.color.r());
                    count += 1.0;
                }
            }
            sum / count.max(1.0)
        };
        assert!(
            mean_red(true) > mean_red(false) + 100.0,
            "the gradient runs red to blue: {} vs {}",
            mean_red(true),
            mean_red(false)
        );
    }

    #[test]
    fn a_gradient_stop_opacity_fades_instead_of_painting_solid() {
        let shape = parse(
            r##"<svg width="16" height="16" viewBox="0 0 16 16">
                 <defs><linearGradient id="fade"><stop offset="0" stop-color="#ffffff"/><stop offset="1" stop-color="#ffffff" stop-opacity="0"/></linearGradient></defs>
                 <rect x="0" y="0" width="16" height="16" fill="url(#fade)"/>
               </svg>"##,
        )
        .expect("parses");
        let alphas: Vec<u8> = shape.mesh.vertices.iter().map(|vertex| vertex.color.a()).collect();
        let min = *alphas.iter().min().expect("vertices");
        let max = *alphas.iter().max().expect("vertices");
        assert!(
            max > 200 && min < 40,
            "stop-opacity interpolates across the shape: {min}..{max}"
        );
        // A white fade stays white: in the premultiplied color every channel
        // equals the alpha. Multiplying the alpha a second time would darken
        // it (the semi-transparent part of the icon turned near black).
        for vertex in &shape.mesh.vertices {
            let color = vertex.color;
            if (10..245).contains(&color.a()) {
                assert_eq!(
                    (color.r(), color.g(), color.b()),
                    (color.a(), color.a(), color.a()),
                    "a fading white gradient keeps its colour: {color:?}"
                );
            }
        }
    }

    #[test]
    fn a_referenced_gradient_inherits_its_stops() {
        let shape = parse(
            r##"<svg width="16" height="16" viewBox="0 0 16 16">
                 <defs>
                   <linearGradient id="base"><stop offset="0" stop-color="#00ff00"/><stop offset="1" stop-color="#00ff00"/></linearGradient>
                   <linearGradient id="derived" xlink:href="#base" x1="0" y1="0" x2="1" y2="0"/>
                 </defs>
                 <rect x="0" y="0" width="16" height="16" fill="url(#derived)"/>
               </svg>"##,
        )
        .expect("parses");
        assert!(!shape.mesh.is_empty());
        assert!(
            shape
                .mesh
                .vertices
                .iter()
                .all(|vertex| vertex.color.g() > 200 && vertex.color.r() < 40),
            "the referenced stops paint green"
        );
    }

    #[test]
    fn a_gradient_spans_its_element_bounding_box() {
        let shape = parse(
            r##"<svg width="16" height="16" viewBox="0 0 16 16">
                 <defs><linearGradient id="g"><stop offset="0" stop-color="#ff0000"/><stop offset="1" stop-color="#0000ff"/></linearGradient></defs>
                 <rect x="8" y="8" width="8" height="8" fill="url(#g)"/>
               </svg>"##,
        )
        .expect("parses");
        assert!(
            shape
                .mesh
                .vertices
                .iter()
                .all(|vertex| vertex.pos.x >= CANVAS * 0.5 - 0.5
                    && vertex.pos.y >= CANVAS * 0.5 - 0.5),
            "only the rect is painted"
        );
        assert!(
            shape
                .mesh
                .vertices
                .iter()
                .any(|vertex| vertex.color.r() > 150)
                && shape
                    .mesh
                    .vertices
                    .iter()
                    .any(|vertex| vertex.color.b() > 150),
            "objectBoundingBox maps the stops onto the rect itself"
        );
    }

    #[test]
    fn baked_icons_keep_the_requested_texel_size() {
        assert_eq!(raster_size(16.0, 16.0, 1.0), [16, 16]);
        assert_eq!(raster_size(16.0, 16.0, 2.0), [32, 32]);
        assert_eq!(raster_size(0.0, -3.0, 1.0), [1, 1]);
        // A hostile style cannot ask for a huge texture.
        assert_eq!(raster_size(10_000.0, 10_000.0, 4.0), [256, 256]);
        // A broken pixels-per-point falls back to 1.
        assert_eq!(raster_size(16.0, 16.0, f32::NAN), [16, 16]);
    }

    #[test]
    fn the_street_lamp_bakes_into_a_small_upright_texture() {
        let shape = load("presets/misc/streetlamp.svg").expect("lamp resolves");
        let image = rasterize(&shape, 16, 16).expect("the lamp bakes");
        assert_eq!(image.resolution(), [16, 16]);
        let painted: Vec<(usize, usize)> = image
            .pixels()
            .iter()
            .enumerate()
            .filter(|(_, pixel)| pixel.a() > 0)
            .map(|(index, _)| (index % 16, index / 16))
            .collect();
        assert!(!painted.is_empty(), "the lamp has visible pixels");
        let min_x = painted.iter().map(|(x, _)| *x).min().unwrap();
        let max_x = painted.iter().map(|(x, _)| *x).max().unwrap();
        let min_y = painted.iter().map(|(_, y)| *y).min().unwrap();
        let max_y = painted.iter().map(|(_, y)| *y).max().unwrap();
        // The source viewBox is 7x16, so the lamp is upright and narrow.
        assert!(max_y - min_y + 1 >= 10, "lamp is tall: y {min_y}..{max_y}");
        assert!(max_x - min_x + 1 <= 10, "lamp is narrow: x {min_x}..{max_x}");
    }

    #[test]
    fn text_icons_are_not_baked() {
        let shape = parse(
            r##"<svg width="16" height="16" viewBox="0 0 16 16">
                 <rect x="0" y="0" width="16" height="16" fill="#ff0000"/>
                 <text x="2" y="8">A</text>
               </svg>"##,
        )
        .expect("parses");
        assert!(!is_rasterizable(&shape));
        assert!(rasterize(&shape, 16, 16).is_none());
        // An icon with no drawable geometry bakes to nothing as well.
        let empty = parse(r#"<svg width="16" height="16"></svg>"#).expect("parses");
        assert!(rasterize(&empty, 16, 16).is_none());
    }

}
