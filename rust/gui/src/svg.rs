//! A small SVG reader for MapCSS `icon-image`, `repeat-image` and pattern
//! fills.
//!
//! The bundled JOSM icons are plain SVG 1.1 drawings: paths, basic shapes,
//! groups, transforms, solid colours and gradients. Pulling in a full SVG
//! engine (resvg/usvg) would add a large dependency chain for that subset, so
//! this module parses the document itself, flattens curves and arcs, and
//! produces a triangle mesh plus stroked paths. Unsupported features (text,
//! filters, clip paths, embedded images) are ignored; an icon that cannot be
//! read falls back to the category marker in [`crate::map`].

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use egui::{Color32, Mesh, Painter, Pos2, Shape, Stroke, Vec2};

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
}

/// A parsed icon in a 32 by 32 coordinate box.
#[derive(Clone, Debug, Default)]
pub struct IconShape {
    pub mesh: Mesh,
    pub strokes: Vec<IconStroke>,
    /// The SVG's declared size in points, used to space `repeat-image` tiles.
    pub natural_width: f32,
    pub natural_height: f32,
}

impl IconShape {
    pub fn is_empty(&self) -> bool {
        self.mesh.is_empty() && self.strokes.is_empty()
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
}

/// Inherited paint state of a group or element.
#[derive(Clone, Copy, Debug)]
struct Paint {
    fill: Option<Color32>,
    stroke: Option<Color32>,
    stroke_width: f32,
    fill_even_odd: bool,
    opacity: f32,
    fill_opacity: f32,
    stroke_opacity: f32,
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
        }
    }
}

impl Paint {
    fn fill_color(self) -> Option<Color32> {
        self.fill.map(|color| {
            with_alpha(
                color,
                f32::from(color.a()) / 255.0 * self.fill_opacity * self.opacity,
            )
        })
    }

    fn stroke_color(self) -> Option<Color32> {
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

/// Resolves an `icon-image` name to a file on disk. Absolute paths win, then
/// `ROSM_STYLE_IMAGES`, then the repository's `resources/images` tree.
pub fn icon_path(name: &str) -> Option<PathBuf> {
    let name = name.trim().trim_matches(['"', '\'']);
    if name.is_empty() {
        return None;
    }
    let direct = Path::new(name);
    if direct.is_absolute() && direct.is_file() {
        return Some(direct.to_path_buf());
    }
    let mut roots = Vec::new();
    if let Ok(dir) = std::env::var("ROSM_STYLE_IMAGES")
        && !dir.trim().is_empty()
    {
        roots.push(PathBuf::from(dir));
    }
    roots.push(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../resources/images"));
    roots.push(PathBuf::from("resources/images"));
    roots.push(PathBuf::from("."));
    for root in roots {
        let candidate = root.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// Loads and caches an icon by its style path. A failed load is cached too so
/// a missing icon does not hit the filesystem every frame.
pub fn load(name: &str) -> Option<Rc<IconShape>> {
    thread_local! {
        static CACHE: RefCell<HashMap<String, Option<Rc<IconShape>>>> =
            RefCell::new(HashMap::new());
    }
    let Some(path) = icon_path(name) else {
        return None;
    };
    let key = path.to_string_lossy().to_string();
    CACHE.with(|cache| {
        if let Some(hit) = cache.borrow().get(&key) {
            return hit.clone();
        }
        let shape = std::fs::read_to_string(&path)
            .ok()
            .and_then(|text| parse(&text))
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
    let scale_x = (width / CANVAS).max(0.01);
    let scale_y = (height / CANVAS).max(0.01);
    let opacity = opacity.clamp(0.0, 1.0);
    if !shape.mesh.is_empty() {
        let mut mesh = shape.mesh.clone();
        for vertex in &mut mesh.vertices {
            let local = vertex.pos.to_vec2() - Vec2::splat(CANVAS * 0.5);
            vertex.pos = center + Vec2::new(local.x * scale_x, local.y * scale_y);
            vertex.color = with_alpha(vertex.color, opacity);
        }
        painter.add(Shape::mesh(mesh));
    }
    for stroke in &shape.strokes {
        let points: Vec<Pos2> = stroke
            .points
            .iter()
            .map(|point| {
                let local = point.to_vec2() - Vec2::splat(CANVAS * 0.5);
                center + Vec2::new(local.x * scale_x, local.y * scale_y)
            })
            .collect();
        if points.len() < 2 {
            continue;
        }
        let stroke_style = Stroke::new(
            (stroke.width * scale_x.min(scale_y)).max(0.5),
            with_alpha(stroke.color, opacity),
        );
        if stroke.closed {
            painter.add(Shape::closed_line(points, stroke_style));
        } else {
            painter.add(Shape::line(points, stroke_style));
        }
    }
}

/// Parses one SVG document into an [`IconShape`].
pub fn parse(text: &str) -> Option<IconShape> {
    let mut gradients = HashMap::new();
    collect_gradients(text, &mut gradients);
    let mut parser = Parser {
        text,
        position: 0,
        gradients,
    };
    let root = parser.root_transform()?;
    let (natural_width, natural_height) = parser.root_size().unwrap_or((32.0, 32.0));
    let mut out = IconShape {
        natural_width,
        natural_height,
        ..IconShape::default()
    };
    let mut stack: Vec<(Transform, Paint)> = vec![(root, Paint::default())];
    while let Some(tag) = parser.next_tag() {
        if tag.closing {
            if matches!(tag.name.as_str(), "g" | "svg" | "a" | "switch") {
                if stack.len() > 1 {
                    stack.pop();
                }
            }
            continue;
        }
        let parent = *stack.last()?;
        let transform = match tag.attr("transform") {
            Some(value) => parent.0.then(parse_transform(value)),
            None => parent.0,
        };
        let mut paint = parent.1;
        apply_paint(&mut paint, &tag, &parser.gradients);
        let name = tag.name.as_str();
        if matches!(
            name,
            "g" | "svg" | "a" | "switch" | "defs" | "symbol" | "clipPath" | "mask"
        ) {
            if !tag.self_closing {
                stack.push((transform, paint));
            }
            continue;
        }
        if name == "defs" || name == "title" || name == "metadata" || name == "style" {
            continue;
        }
        let mut subpaths = Vec::new();
        match name {
            "path" => {
                if let Some(data) = tag.attr("d") {
                    flatten_path(data, &mut subpaths);
                }
            }
            "rect" => rect_subpath(&tag, &mut subpaths),
            "circle" | "ellipse" => ellipse_subpath(&tag, name == "circle", &mut subpaths),
            "polygon" | "polyline" => polygon_subpath(&tag, name == "polygon", &mut subpaths),
            "line" => {
                let x1 = number(&tag, "x1").unwrap_or(0.0);
                let y1 = number(&tag, "y1").unwrap_or(0.0);
                let x2 = number(&tag, "x2").unwrap_or(0.0);
                let y2 = number(&tag, "y2").unwrap_or(0.0);
                subpaths.push(SubPath {
                    points: vec![Pos2::new(x1, y1), Pos2::new(x2, y2)],
                    closed: false,
                });
            }
            _ => {}
        }
        if subpaths.is_empty() {
            continue;
        }
        for subpath in &mut subpaths {
            for point in &mut subpath.points {
                *point = transform.apply(*point);
            }
        }
        if let Some(fill) = paint.fill_color() {
            let rings: Vec<Vec<Pos2>> = subpaths
                .iter()
                .filter(|subpath| subpath.points.len() >= 3)
                .map(|subpath| subpath.points.clone())
                .collect();
            if !rings.is_empty() {
                crate::area::fill_mesh_step(
                    &mut out.mesh,
                    &rings,
                    fill,
                    0.2,
                    paint.fill_even_odd,
                );
            }
        }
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
                out.strokes.push(IconStroke {
                    points,
                    closed: subpath.closed,
                    color,
                    width: paint.stroke_width * stroke_scale,
                });
            }
        }
    }
    Some(out)
}

/// Reads `width`, `height` and `viewBox` from the root element and builds the
/// transform that maps the drawing into the 32 unit canvas, preserving aspect.
impl Parser<'_> {
    fn root_transform(&self) -> Option<Transform> {
    let mut parser = Parser {
        text: self.text,
        position: 0,
        gradients: HashMap::new(),
    };
    while let Some(tag) = parser.next_tag() {
        if tag.name != "svg" {
            continue;
        }
        let width = tag.attr("width").and_then(parse_length).unwrap_or(32.0);
        let height = tag.attr("height").and_then(parse_length).unwrap_or(32.0);
        let (min_x, min_y, view_width, view_height) = tag
            .attr("viewBox")
            .map(parse_view_box)
            .unwrap_or((0.0, 0.0, width, height));
        let view_width = if view_width > 0.0 { view_width } else { width };
        let view_height = if view_height > 0.0 { view_height } else { height };
        let scale = (CANVAS / view_width).min(CANVAS / view_height);
        // Centre the drawing in the square canvas.
        let offset_x = (CANVAS - view_width * scale) * 0.5;
        let offset_y = (CANVAS - view_height * scale) * 0.5;
        return Some(
            Transform::translate(offset_x, offset_y)
                .then(Transform::scale(scale, scale))
                .then(Transform::translate(-min_x, -min_y)),
        );
    }
    None
    }
}

impl Parser<'_> {
    /// The root SVG's declared width and height in points.
    fn root_size(&self) -> Option<(f32, f32)> {
        let mut parser = Parser {
            text: self.text,
            position: 0,
            gradients: HashMap::new(),
        };
        while let Some(tag) = parser.next_tag() {
            if tag.name == "svg" {
                let width = tag.attr("width").and_then(parse_length).unwrap_or(32.0);
                let height = tag.attr("height").and_then(parse_length).unwrap_or(32.0);
                return Some((width.max(1.0), height.max(1.0)));
            }
        }
        None
    }
}

/// Collects a solid fallback colour for each gradient: the first stop.
fn collect_gradients(text: &str, gradients: &mut HashMap<String, Color32>) {
    let mut parser = Parser {
        text,
        position: 0,
        gradients: HashMap::new(),
    };
    let mut current: Option<String> = None;
    while let Some(tag) = parser.next_tag() {
        match tag.name.as_str() {
            "linearGradient" | "radialGradient" => {
                current = tag.attr("id").map(str::to_owned);
            }
            "stop" => {
                if let Some(id) = &current
                    && !gradients.contains_key(id)
                {
                    let mut paint = Paint {
                        fill: None,
                        ..Paint::default()
                    };
                    apply_paint(&mut paint, &tag, &HashMap::new());
                    let styled = tag
                        .attr("style")
                        .and_then(|style| {
                            style.split(';').find_map(|declaration| {
                                let (key, value) = declaration.split_once(':')?;
                                (key.trim() == "stop-color").then(|| value.trim())
                            })
                        })
                        .and_then(|value| parse_paint_with(value, &HashMap::new()));
                    let color = tag
                        .attr("stop-color")
                        .and_then(|value| parse_paint_with(value, &HashMap::new()))
                        .or(styled)
                        .or(paint.fill)
                        .unwrap_or(Color32::from_gray(128));
                    gradients.insert(id.clone(), color);
                }
            }
            _ => {
                if tag.closing && matches!(tag.name.as_str(), "linearGradient" | "radialGradient") {
                    current = None;
                }
            }
        }
    }
}

fn apply_paint(paint: &mut Paint, tag: &Tag, gradients: &HashMap<String, Color32>) {
    let mut apply = |key: &str, value: &str| match key {
        "fill" => paint.fill = parse_paint_with(value, gradients),
        "stroke" => paint.stroke = parse_paint_with(value, gradients),
        "stroke-width" => paint.stroke_width = parse_length(value).unwrap_or(paint.stroke_width),
        "fill-rule" => paint.fill_even_odd = value.trim() == "evenodd",
        "opacity" => paint.opacity = parse_float(value).unwrap_or(paint.opacity),
        "fill-opacity" => paint.fill_opacity = parse_float(value).unwrap_or(paint.fill_opacity),
        "stroke-opacity" => {
            paint.stroke_opacity = parse_float(value).unwrap_or(paint.stroke_opacity)
        }
        "display" => {
            if value.trim() == "none" {
                paint.fill = None;
                paint.stroke = None;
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

fn parse_paint_with(value: &str, gradients: &HashMap<String, Color32>) -> Option<Color32> {
    let value = value.trim();
    if value == "none" || value == "transparent" {
        return None;
    }
    if let Some(id) = value
        .strip_prefix("url(#")
        .and_then(|rest| rest.strip_suffix(')'))
    {
        return Some(
            gradients
                .get(id)
                .copied()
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
    gradients: HashMap<String, Color32>,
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

fn parse_length(value: &str) -> Option<f32> {
    let value = value.trim();
    let number: String = value
        .chars()
        .take_while(|character| {
            character.is_ascii_digit()
                || matches!(character, '.' | '-' | '+' | 'e' | 'E')
        })
        .collect();
    number.parse().ok()
}

fn parse_float(value: &str) -> Option<f32> {
    value.trim().parse().ok()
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
    fn icon_geometry_stays_inside_the_canvas() {
        for icon in [
            "presets/misc/contact.svg",
            "presets/sightseeing/viewpoint.svg",
            "presets/leisure/bench.svg",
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
    fn loads_a_bundled_icon_from_the_style_images() {
        let shape = load("presets/misc/contact.svg").expect("contact icon resolves");
        assert!(!shape.is_empty());
    }
}
