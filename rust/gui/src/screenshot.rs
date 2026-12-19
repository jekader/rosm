//! Headless renderer used to prove the map draws without a window and to
//! benchmark frames.
//!
//! It runs the same [`RosmApp::ui`] code the interactive window runs, tessellates
//! the resulting egui shapes and rasterises them with `egui-wgpu` into an
//! offscreen texture. The screenshot path reads the texture back and writes a
//! PNG; the benchmark path repeats the render and reports the phase timings.

use std::path::Path;
use std::time::{Duration, Instant};

use crate::app::RosmApp;
use crate::map::PaintStats;

/// Time spent in one headless frame, split by phase.
#[derive(Clone, Copy, Debug, Default)]
pub struct FrameTiming {
    /// Both UI passes (`RosmApp::show`, including shape building).
    pub ui: Duration,
    /// egui tessellation of the second pass.
    pub tessellate: Duration,
    /// Buffer upload, render pass and waiting for the GPU.
    pub gpu: Duration,
}

impl FrameTiming {
    pub fn total(&self) -> Duration {
        self.ui + self.tessellate + self.gpu
    }
}

/// Result of a `--bench-frames` run.
#[derive(Clone, Debug, Default)]
pub struct BenchReport {
    pub frames: Vec<FrameTiming>,
    /// Paint statistics of the last frame.
    pub stats: PaintStats,
    /// Tessellated egui shapes in the last frame.
    pub shapes: usize,
}

impl BenchReport {
    pub fn average(&self) -> FrameTiming {
        let count = self.frames.len().max(1) as u32;
        let sum = self.frames.iter().fold(FrameTiming::default(), |sum, frame| {
            FrameTiming {
                ui: sum.ui + frame.ui,
                tessellate: sum.tessellate + frame.tessellate,
                gpu: sum.gpu + frame.gpu,
            }
        });
        FrameTiming {
            ui: sum.ui / count,
            tessellate: sum.tessellate / count,
            gpu: sum.gpu / count,
        }
    }
}

/// One offscreen wgpu target plus the egui renderer, reusable across frames.
struct HeadlessRenderer {
    device: wgpu::Device,
    queue: wgpu::Queue,
    renderer: egui_wgpu::Renderer,
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    context: egui::Context,
    raw_input: egui::RawInput,
    width: u32,
    height: u32,
    /// The cursor icon the last frame asked the platform for.
    last_cursor_icon: egui::CursorIcon,
}

impl HeadlessRenderer {
    fn new(width: u32, height: u32) -> Result<Self, Box<dyn std::error::Error>> {
        Self::new_at(width, height, 1.0)
    }

    /// [`Self::new`] with an explicit `pixels_per_point`, simulating a HiDPI
    /// window: the pixel target keeps `width` x `height` physical pixels, so
    /// the logical screen is `width / ppp` x `height / ppp` points.
    fn new_at(
        width: u32,
        height: u32,
        pixels_per_point: f32,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let width = width.max(1);
        let height = height.max(1);
        let pixels_per_point = if pixels_per_point.is_finite() && pixels_per_point > 0.0 {
            pixels_per_point
        } else {
            1.0
        };

        let instance =
            wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::LowPower,
            compatible_surface: None,
            ..Default::default()
        }))?;
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("rosm-gui screenshot device"),
            ..Default::default()
        }))?;

        let format = wgpu::TextureFormat::Rgba8UnormSrgb;
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("rosm-gui screenshot target"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());

        let context = egui::Context::default();
        let screen_rect = egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(width as f32 / pixels_per_point, height as f32 / pixels_per_point),
        );
        let mut raw_input = egui::RawInput {
            screen_rect: Some(screen_rect),
            ..Default::default()
        };
        // The native scale is what egui multiplies its zoom factor by. The
        // app's interface scale stays the zoom factor, so the frame lays out
        // in logical points and the target keeps its physical pixels.
        if let Some(viewport) = raw_input.viewports.get_mut(&egui::ViewportId::ROOT) {
            viewport.native_pixels_per_point = Some(pixels_per_point);
        }
        // Put the pointer over the map so the status bar has a cursor position.
        raw_input
            .events
            .push(egui::Event::PointerMoved(screen_rect.center()));

        let renderer = egui_wgpu::Renderer::new(&device, format, egui_wgpu::RendererOptions::PREDICTABLE);
        Ok(Self {
            device,
            queue,
            renderer,
            texture,
            view,
            context,
            raw_input,
            width,
            height,
            last_cursor_icon: egui::CursorIcon::Default,
        })
    }

    /// Runs both UI passes, tessellates and draws one frame, reporting text
    /// that is clipped sideways or uses a glyph the font lacks.
    fn render(
        &mut self,
        app: &mut RosmApp,
    ) -> Result<(FrameTiming, usize, Vec<String>), Box<dyn std::error::Error>> {
        // A headless frame has no pointer of its own: the map cursor is only
        // painted when a script placed one with `cursor-at`.
        app.headless = true;
        let ui_start = Instant::now();
        // Two passes: the first lays the panels out, the second draws with the
        // cursor position the first pass discovered. A scripted menu needs a
        // third: the pass that opens a popup only runs its invisible sizing
        // pass, and the next one paints it.
        let passes = if app.shell.open_file_submenu.is_some() {
            // The submenu itself needs a hover, sizing and painting pass after
            // the File menu's own three.
            6
        } else if app.shell.open_presets_submenu.is_some() {
            // Preset submenus nest: every level costs a hover, a sizing and a
            // painting pass, and the last one fades in.
            12
        } else if app.shell.menu_screenshot {
            3
        } else {
            2
        };
        let mut output = None;
        for pass_index in 0..passes {
            let mut raw_input = self.raw_input.clone();
            // A scripted submenu opens by hover: inject the pointer over its
            // button once the File menu has laid it out.
            if let Some(pos) = app.shell.menu_pointer {
                raw_input.events.push(egui::Event::PointerMoved(pos));
            }
            let mut pass = self.context.run_ui(raw_input, |ui| app.show(ui));
            if pass_index == passes - 1 {
                output = Some(pass);
                break;
            }
            for (id, deltas) in &pass.textures_delta.set {
                for delta in deltas {
                    self.renderer.update_texture(&self.device, &self.queue, *id, delta);
                }
            }
            for id in &pass.textures_delta.free {
                self.renderer.free_texture(id);
            }
            pass.textures_delta.clear();
        }
        let output = output.expect("the headless passes run");
        let mut textures_delta = output.textures_delta;
        self.last_cursor_icon = output.platform_output.cursor_icon;
        for (id, deltas) in &textures_delta.set {
            for delta in deltas {
                self.renderer.update_texture(&self.device, &self.queue, *id, delta);
            }
        }
        let ui = ui_start.elapsed();
        let layout_problems = self.layout_problems(app, &output.shapes);

        let tessellate_start = Instant::now();
        let paint_jobs = self.context.tessellate(output.shapes, output.pixels_per_point);
        let tessellate = tessellate_start.elapsed();
        let shapes = paint_jobs.len();

        let gpu_start = Instant::now();
        let screen_descriptor = egui_wgpu::ScreenDescriptor {
            size_in_pixels: [self.width, self.height],
            pixels_per_point: output.pixels_per_point,
        };
        let mut encoder = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("rosm-gui screenshot encoder"),
        });
        let user_commands = self.renderer.update_buffers(
            &self.device,
            &self.queue,
            &mut encoder,
            &paint_jobs,
            &screen_descriptor,
        );
        {
            let pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("rosm-gui screenshot pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.view,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: 0.05,
                            g: 0.06,
                            b: 0.08,
                            a: 1.0,
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            self.renderer
                .render(&mut pass.forget_lifetime(), &paint_jobs, &screen_descriptor);
        }
        self.queue.submit(
            user_commands
                .into_iter()
                .chain(std::iter::once(encoder.finish())),
        );
        self.device.poll(wgpu::PollType::wait_indefinitely())?;
        let gpu = gpu_start.elapsed();

        for id in &textures_delta.free {
            self.renderer.free_texture(id);
        }
        textures_delta.clear();

        Ok((
            FrameTiming {
                ui,
                tessellate,
                gpu,
            },
            shapes,
            layout_problems,
        ))
    }

    /// Walks the frame's text shapes and reports the two layout faults a
    /// screenshot can prove: text drawn past its clip rectangle sideways (a
    /// button or label running out of its row) and characters the selected
    /// font has no glyph for (tofu boxes).
    ///
    /// Map labels are skipped for the clipping check: a label that runs off
    /// the edge of the map is clipped on purpose. Text inside a floating
    /// window, a menu, the docks or the toolbar is checked, because the map
    /// rectangle does not bound it.
    fn layout_problems(&mut self, app: &RosmApp, shapes: &[egui::epaint::ClippedShape]) -> Vec<String> {
        // Text shapes are in points, so the screen bound must be too: at 2x
        // the pixel target is twice the logical size.
        let ppp = self.context.pixels_per_point().max(0.01);
        let screen = egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(self.width as f32 / ppp, self.height as f32 / ppp),
        );
        let map = app.last_map_rect;
        let mut problems = Vec::new();
        let mut checked: Vec<(egui::Rect, String, egui::Rect)> = Vec::new();
        // FontId carries an f32 size, so key the cache by family, size bits
        // and character instead.
        let mut glyphs: std::collections::HashSet<(egui::FontFamily, u32, char)> =
            std::collections::HashSet::new();
        let mut texts = Vec::new();
        collect_text_shapes(shapes, &mut texts);
        for (clip, text) in texts {
            // The galley rect can be as wide as the wrap width; the mesh
            // bounds are the tight box around the glyphs actually drawn.
            let rect = text.galley.mesh_bounds.translate(text.pos.to_vec2());
            // Map labels are clipped at the map edge by design.
            let is_map_label = map.is_some_and(|map| clip.contains_rect(map));
            if !is_map_label && text.angle == 0.0 {
                let slack = 2.0;
                // A single-line text edit scrolls its content: the text starts
                // at the field's left edge and is wider than the field. That
                // is an input, not a clipped button.
                let is_input_text = rect.left() - clip.left() < 4.0 && rect.height() <= 22.0;
                let vertically_clipped =
                    rect.bottom() > clip.bottom() + slack || rect.top() < clip.top() - slack;
                if !is_input_text {
                    if rect.left() < clip.left() - slack || rect.right() > clip.right() + slack {
                        problems.push(format!(
                            "clipped text {:?}: x {:.1}..{:.1} outside clip {:.1}..{:.1}",
                            text.galley.text(),
                            rect.left(),
                            rect.right(),
                            clip.left(),
                            clip.right()
                        ));
                    }
                    if rect.right() > screen.right() + slack || rect.left() < screen.left() - slack
                    {
                        problems.push(format!(
                            "text {:?} outside the screen: x {:.1}..{:.1}",
                            text.galley.text(),
                            rect.left(),
                            rect.right()
                        ));
                    }
                }
                let label = text.galley.text().to_owned();
                if !vertically_clipped && !label.trim().is_empty() {
                    for (other, other_label, other_clip) in &checked {
                        if *other_clip != clip {
                            continue;
                        }
                        let overlap = rect.intersect(*other);
                        if overlap.width() > 1.0
                            && overlap.height() > 1.0
                            && label != *other_label
                        {
                            problems.push(format!(
                                "overlapping text {label:?} and {other_label:?} at {:?}",
                                overlap
                            ));
                        }
                    }
                    checked.push((rect, label, clip));
                }
            }
            for section in &text.galley.job.sections {
                let font = section.format.font_id.clone();
                let bytes = text.galley.job.text.as_bytes();
                let range = section.byte_range.clone();
                let Some(chunk) = bytes.get(range.start.0..range.end.0) else {
                    continue;
                };
                let chunk = String::from_utf8_lossy(chunk);
                for c in chunk.chars() {
                    if c.is_ascii() || c.is_control() {
                        continue;
                    }
                    let key = (font.family.clone(), font.size.to_bits(), c);
                    if glyphs.contains(&key) {
                        continue;
                    }
                    let has = self.context.fonts_mut(|fonts| fonts.has_glyph(&font, c));
                    glyphs.insert(key);
                    if !has {
                        problems.push(format!(
                            "missing glyph U+{:04X} {c:?} in {:?} (font {:?})",
                            c as u32,
                            text.galley.text(),
                            font.family
                        ));
                    }
                }
            }
        }
        problems.sort();
        problems.dedup();
        problems
    }

    /// Reads the last rendered frame back as tightly packed RGBA rows.
    fn read_rgba(&self) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
        let width = self.width;
        let height = self.height;
        let bytes_per_pixel = 4u32;
        let unpadded_bytes_per_row = width * bytes_per_pixel;
        let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let padded_bytes_per_row = unpadded_bytes_per_row.div_ceil(align) * align;
        let output_buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("rosm-gui screenshot readback"),
            size: u64::from(padded_bytes_per_row) * u64::from(height),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("rosm-gui screenshot readback encoder"),
        });
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &self.texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &output_buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded_bytes_per_row),
                    rows_per_image: Some(height),
                },
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        self.queue.submit(std::iter::once(encoder.finish()));

        let slice = output_buffer.slice(..);
        let (sender, receiver) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |result| {
            let _ = sender.send(result);
        });
        self.device.poll(wgpu::PollType::wait_indefinitely())?;
        receiver.recv()??;
        let mapped = slice.get_mapped_range()?;

        let mut pixels = Vec::with_capacity((width * height * bytes_per_pixel) as usize);
        for row in 0..height {
            let start = (row * padded_bytes_per_row) as usize;
            pixels.extend_from_slice(&mapped[start..start + unpadded_bytes_per_row as usize]);
        }
        drop(mapped);
        output_buffer.unmap();
        Ok(pixels)
    }
}

/// Renders one frame of `app` at `width`x`height` and saves it as a PNG.
#[cfg(test)]
pub fn render_frame(
    app: &mut RosmApp,
    width: u32,
    height: u32,
    path: &Path,
) -> Result<(), Box<dyn std::error::Error>> {
    render_frame_report(app, width, height, path).map(|_| ())
}

/// [`render_frame`], returning the layout problems the frame shows: text
/// clipped sideways and characters the font cannot render.
pub fn render_frame_report(
    app: &mut RosmApp,
    width: u32,
    height: u32,
    path: &Path,
) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    render_frame_report_at(app, width, height, 1.0, path)
}

/// [`render_frame_report`] at an explicit `pixels_per_point`, for HiDPI
/// screenshot runs: the PNG keeps `width` x `height` physical pixels while the
/// UI lays out in `width / pixels_per_point` logical points.
pub fn render_frame_report_at(
    app: &mut RosmApp,
    width: u32,
    height: u32,
    pixels_per_point: f32,
    path: &Path,
) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let mut renderer = HeadlessRenderer::new_at(width, height, pixels_per_point)?;
    let (timing, _, mut problems) = renderer.render(app)?;
    if app.shell.performance.hud || app.perf.level() != crate::adaptive::Level::Full {
        // The HUD shows the previous frame's numbers: record this frame, then
        // render the frame that is saved and checked.
        app.perf
            .record_frame(timing.total(), timing.ui, app.map.last_stats().estimated_vertices());
        let (_, _, second) = renderer.render(app)?;
        problems = second;
    }
    let pixels = renderer.read_rgba()?;

    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    image::save_buffer(
        path,
        &pixels,
        renderer.width,
        renderer.height,
        image::ColorType::Rgba8,
    )?;
    Ok(problems)
}

/// Flattens nested shapes into `(clip rect, text shape)` pairs.
fn collect_text_shapes<'a>(
    shapes: &'a [egui::epaint::ClippedShape],
    out: &mut Vec<(egui::Rect, &'a egui::epaint::TextShape)>,
) {
    fn walk<'a>(
        shape: &'a egui::Shape,
        clip: egui::Rect,
        out: &mut Vec<(egui::Rect, &'a egui::epaint::TextShape)>,
    ) {
        match shape {
            egui::Shape::Text(text) => out.push((clip, text)),
            egui::Shape::Vec(shapes) => {
                for shape in shapes {
                    walk(shape, clip, out);
                }
            }
            _ => {}
        }
    }
    for clipped in shapes {
        walk(&clipped.shape, clipped.clip_rect, out);
    }
}

/// Renders `frames` frames after one warm-up frame and reports their timings.
pub fn bench_frames(
    app: &mut RosmApp,
    width: u32,
    height: u32,
    frames: usize,
) -> Result<BenchReport, Box<dyn std::error::Error>> {
    bench_frames_with(app, width, height, frames, |_| {})
}

/// [`bench_frames`] with a hook that runs before every measured frame, for
/// benchmarks that change the view (panning) between frames.
pub fn bench_frames_with(
    app: &mut RosmApp,
    width: u32,
    height: u32,
    frames: usize,
    mut before_frame: impl FnMut(&mut RosmApp),
) -> Result<BenchReport, Box<dyn std::error::Error>> {
    let mut renderer = HeadlessRenderer::new(width, height)?;
    renderer.render(app)?;
    let mut report = BenchReport::default();
    for _ in 0..frames.max(1) {
        before_frame(app);
        let (timing, shapes, _) = renderer.render(app)?;
        app.perf
            .record_frame(timing.total(), timing.ui, app.map.last_stats().estimated_vertices());
        report.frames.push(timing);
        report.shapes = shapes;
        report.stats = app.map.last_stats();
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cursor::{Base, ForcedPointer, MapCursor, Overlay};
    use crate::osm::PrimitiveRef;
    use crate::tools::SelectCandidate;
    use std::collections::HashSet;
    use std::sync::Mutex;

    /// The software GPU adapter is shared by the tests in this binary; render
    /// one frame at a time so two wgpu devices do not fight over memory.
    static RENDER_LOCK: Mutex<()> = Mutex::new(());

    fn fixture() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/crossingWays.osm")
    }

    fn style_fixture() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/styles.osm")
    }

    /// FNV-1a over the rendered pixels.
    fn image_hash(image: &image::RgbaImage) -> u64 {
        let mut hash = 0xcbf2_9ce4_8422_2325u64;
        for byte in image.as_raw() {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        hash
    }

    /// A fixed view painted twice: once with the cached way meshes and once
    /// with the line shapes they replaced. Both renders use the same software
    /// GPU in this process, so the comparison is exact.
    #[test]
    fn way_meshes_render_like_line_shapes() {
        let view = || {
            let mut app = RosmApp::open(&fixture()).expect("fixture parses");
            app.set_view(52.90075, 8.4056, 19.0);
            app
        };
        let mut mesh_app = view();
        let mesh = render_and_check(&mut mesh_app, "way-mesh.png");
        let lines = crate::waymesh::with_lines(|| {
            let mut line_app = view();
            render_and_check(&mut line_app, "way-lines.png")
        });
        assert_eq!(
            image_hash(&mesh),
            image_hash(&lines),
            "the way mesh path changed the rendered pixels"
        );
    }

    fn render_and_check(app: &mut RosmApp, name: &str) -> image::RgbaImage {
        render_and_check_sized(app, name, 640, 480)
    }

    fn render_and_check_sized(
        app: &mut RosmApp,
        name: &str,
        width: u32,
        height: u32,
    ) -> image::RgbaImage {
        let _guard = RENDER_LOCK
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let dir = std::env::temp_dir().join("rosm-gui-screenshot-test");
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join(name);

        render_frame(app, width, height, &path).expect("headless render");

        let image = image::open(&path).expect("png decodes").to_rgba8();
        assert_eq!(image.dimensions(), (width, height));

        let colours: HashSet<[u8; 4]> = image.pixels().map(|pixel| pixel.0).collect();
        assert!(
            colours.len() > 50,
            "expected a rendered map, got {} distinct colours",
            colours.len()
        );
        let background = crate::map::MAP_BACKGROUND;
        let non_background = image
            .pixels()
            .filter(|pixel| pixel.0[..3] != [background.r(), background.g(), background.b()])
            .count();
        assert!(
            non_background > 1000,
            "expected ways and nodes, only {non_background} non-background pixels"
        );
        image
    }

    fn node_markers_fixture() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/node-markers.osm")
    }

    fn marker_box(
        image: &image::RgbaImage,
        pos: egui::Pos2,
        scale: f32,
        predicate: impl Fn([u8; 4]) -> bool,
    ) -> (u32, u32, u32, u32) {
        let cx = (pos.x * scale).round() as i32;
        let cy = (pos.y * scale).round() as i32;
        let radius = (10.0 * scale).round() as i32;
        let (mut min_x, mut min_y) = (u32::MAX, u32::MAX);
        let (mut max_x, mut max_y) = (0u32, 0u32);
        for y in (cy - radius).max(0)..=(cy + radius).min(image.height() as i32 - 1) {
            for x in (cx - radius).max(0)..=(cx + radius).min(image.width() as i32 - 1) {
                let pixel = image.get_pixel(x as u32, y as u32).0;
                if !predicate(pixel) {
                    continue;
                }
                min_x = min_x.min(x as u32);
                min_y = min_y.min(y as u32);
                max_x = max_x.max(x as u32);
                max_y = max_y.max(y as u32);
            }
        }
        if min_x == u32::MAX {
            (0, 0, 0, 0)
        } else {
            (max_x - min_x + 1, max_y - min_y + 1, max_x - min_x + 1, max_y - min_y + 1)
        }
    }

    /// Lengths of the contiguous matching runs on the horizontal line through
    /// `pos`: a node square's middle row is one run per side, each exactly as
    /// wide as the outline stroke.
    fn marker_row_runs(
        image: &image::RgbaImage,
        pos: egui::Pos2,
        scale: f32,
        predicate: impl Fn([u8; 4]) -> bool,
    ) -> Vec<u32> {
        let y = (pos.y * scale).round().clamp(0.0, (image.height() - 1) as f32) as u32;
        let center = (pos.x * scale).round() as i64;
        let radius = (10.0 * scale).round() as i64;
        let from = (center - radius).max(0) as u32;
        let to = ((center + radius) as u32).min(image.width() - 1);
        let mut runs = Vec::new();
        let mut current = 0;
        for x in from..=to {
            if predicate(image.get_pixel(x, y).0) {
                current += 1;
            } else if current > 0 {
                runs.push(current);
                current = 0;
            }
        }
        if current > 0 {
            runs.push(current);
        }
        runs
    }

    fn marker_pixel(image: &image::RgbaImage, pos: egui::Pos2, scale: f32) -> [u8; 4] {
        let x = (pos.x * scale).round().clamp(0.0, (image.width() - 1) as f32) as u32;
        let y = (pos.y * scale).round().clamp(0.0, (image.height() - 1) as f32) as u32;
        image.get_pixel(x, y).0
    }

    fn is_yellow(pixel: [u8; 4]) -> bool {
        pixel[0] > 180 && pixel[1] > 180 && pixel[2] < 100
    }
    fn is_cyan(pixel: [u8; 4]) -> bool {
        pixel[0] < 100 && pixel[1] > 180 && pixel[2] > 180
    }
    fn is_red(pixel: [u8; 4]) -> bool {
        pixel[0] > 180 && pixel[1] < 100 && pixel[2] < 100
    }

    #[test]
    fn renders_node_markers_with_josm_sizes_fills_and_selection() {
        let mut app = RosmApp::open(&node_markers_fixture()).expect("node fixture parses");
        crate::script::run_script(&mut app, include_str!("../fixtures/node-markers.script"))
            .expect("node marker script runs");
        let image = render_and_check_sized(&mut app, "node-markers.png", 800, 600);
        let rect = app.last_map_rect.expect("the map was laid out");
        let point = |lat: f64, lon: f64| app.map.screen_pos(rect, lat, lon);
        // Row 1: untagged, tagged, POI, selected. Row 2: multiway, selected
        // multiway, tagged multiway, tagged selected.
        let cases = [
            (47.00046_f64, 8.50085_f64, "untagged"),
            (47.00046, 8.50115, "tagged"),
            (47.00046, 8.50145, "POI"),
            (47.00046, 8.50175, "selected"),
            (47.00024, 8.50085, "multiway"),
            (47.00024, 8.50115, "selected+multiway"),
            (47.00024, 8.50145, "tagged+multiway"),
            (47.00024, 8.50175, "tagged+selected"),
        ];
        let positions: Vec<egui::Pos2> = cases.iter().map(|(lat, lon, _)| point(*lat, *lon)).collect();
        for (pos, _) in positions.iter().zip(&cases) {
            assert!(rect.contains(*pos), "marker at {pos:?} fell outside {rect:?}");
        }
        let expect_size = |label: &str, pos: egui::Pos2, predicate: fn([u8; 4]) -> bool, size: u32| {
            let (w, h, _, _) = marker_box(&image, pos, 1.0, predicate);
            assert!(
                w >= size.saturating_sub(1) && w <= size + 1 && h >= size.saturating_sub(1) && h <= size + 1,
                "{label}: square measured {w}x{h}, expected about {size}x{size}"
            );
        };
        let expect_fill = |label: &str, pos: egui::Pos2, predicate: fn([u8; 4]) -> bool, size: u32| {
            expect_size(label, pos, predicate, size);
            let center = marker_pixel(&image, pos, 1.0);
            assert!(predicate(center), "{label}: center {center:?} is not filled");
        };
        expect_size("untagged", positions[0], is_yellow, 5);
        // The outline is exactly one pixel wide on each side: the middle row
        // is two single-pixel runs, never a smeared two-pixel bar.
        assert_eq!(
            marker_row_runs(&image, positions[0], 1.0, is_yellow),
            vec![1, 1],
            "the untagged 5x5 outline must be 1 px per side"
        );
        assert_eq!(
            marker_row_runs(&image, positions[4], 1.0, is_yellow),
            vec![1, 1],
            "the multiway 7x7 outline must be 1 px per side"
        );
        // The untagged square is an outline only; the centre stays background.
        let center = marker_pixel(&image, positions[0], 1.0);
        assert!(
            !is_yellow(center) && !is_cyan(center) && !is_red(center),
            "an untagged node is unfilled: {center:?}"
        );
        expect_fill("tagged", positions[1], is_cyan, 5);
        assert!(
            marker_box(&image, positions[1], 1.0, is_yellow).0 == 0,
            "a tagged node is cyan filled, not outlined yellow"
        );
        // POI keeps its 16x16 icon and has no cyan marker square.
        let (poi_w, poi_h, _, _) = marker_box(&image, positions[2], 1.0, |pixel| {
            let background = crate::map::MAP_BACKGROUND;
            pixel[0] != background.r() || pixel[1] != background.g() || pixel[2] != background.b()
        });
        assert!(
            poi_w >= 10 && poi_h >= 10 && poi_w <= 18 && poi_h <= 18,
            "the POI icon is 16x16, got {poi_w}x{poi_h}"
        );
        assert!(
            marker_box(&image, positions[2], 1.0, is_cyan).0 == 0,
            "a POI icon must not get a cyan square"
        );
        expect_fill("selected", positions[3], is_red, 5);
        assert!(
            marker_box(&image, positions[3], 1.0, is_yellow).0 == 0,
            "selection overrides the yellow outline with the red fill"
        );
        expect_size("multiway", positions[4], is_yellow, 7);
        expect_fill("selected+multiway", positions[5], is_red, 7);
        expect_fill("tagged+multiway", positions[6], is_cyan, 7);
        expect_fill("tagged+selected", positions[7], is_red, 5);
    }

    #[test]
    fn node_markers_scale_with_hidpi_pixels_per_point() {
        let _guard = RENDER_LOCK
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let mut app = RosmApp::open(&node_markers_fixture()).expect("node fixture parses");
        crate::script::run_script(&mut app, include_str!("../fixtures/node-markers.script"))
            .expect("node marker script runs");
        let dir = std::env::temp_dir().join("rosm-gui-screenshot-test");
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("node-markers-hidpi.png");
        let ppp = 2.0;
        render_frame_report_at(&mut app, 1600, 1200, ppp, &path).expect("headless render");
        let image = image::open(&path).expect("png decodes").to_rgba8();
        let rect = app.last_map_rect.expect("the map was laid out");
        let untagged = app.map.screen_pos(rect, 47.00046, 8.50085);
        let tagged = app.map.screen_pos(rect, 47.00046, 8.50115);
        let selected = app.map.screen_pos(rect, 47.00046, 8.50175);
        // One logical pixel of outline is two crisp physical pixels at 2x,
        // snapped to the grid instead of spread over three.
        assert_eq!(
            marker_row_runs(&image, untagged, ppp, is_yellow),
            vec![2, 2],
            "the 2x outline must be 2 physical px per side"
        );
        // 5 logical points at 2x HiDPI is 10 physical pixels.
        let (w, h, _, _) = marker_box(&image, tagged, ppp, is_cyan);
        assert!(
            w >= 9 && w <= 11 && h >= 9 && h <= 11,
            "the tagged marker is {w}x{h} physical px at 2x, expected about 10x10"
        );
        let (w, h, _, _) = marker_box(&image, selected, ppp, is_red);
        assert!(
            w >= 9 && w <= 11 && h >= 9 && h <= 11,
            "the selected marker is {w}x{h} physical px at 2x, expected about 10x10"
        );
    }

    #[test]
    fn renders_the_fixture_to_a_non_blank_png() {
        let mut app = RosmApp::open(&fixture()).expect("fixture parses");
        render_and_check(&mut app, "map.png");
    }

    #[test]
    fn a_long_chinese_layer_name_wraps_inside_the_dock() {
        // The dock is about 300 points wide: a 24-character Chinese layer
        // name has no spaces, so only character-level break opportunities can
        // wrap it. --check-layout reports text past its clip rect, which is
        // exactly the failure this guards at both desktop widths.
        for (width, height) in [(1280, 800), (1024, 700)] {
            let _guard = RENDER_LOCK
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            let mut app = RosmApp::open(&fixture()).expect("fixture parses");
            crate::script::run_script(
                &mut app,
                "language zh_CN\n\
                 layer-rename data:0 北京市朝阳区建国路88号院东侧超长图层名称\n\
                 dock-section layers on\n",
            )
            .expect("Chinese dock script runs");
            assert_eq!(app.shell.language.code(), "zh_CN");
            let dir = std::env::temp_dir().join("rosm-gui-screenshot-test");
            std::fs::create_dir_all(&dir).expect("temp dir");
            let path = dir.join(format!("cjk-dock-{width}x{height}.png"));
            let problems = render_frame_report(&mut app, width, height, &path)
                .expect("headless render");
            assert!(
                problems.is_empty(),
                "{width}x{height} has layout problems: {problems:#?}"
            );
        }
    }

    #[test]
    fn renders_a_scripted_edit_state() {
        let mut app = RosmApp::open(&fixture()).expect("fixture parses");
        crate::script::run_script(&mut app, include_str!("../fixtures/editing.script"))
            .expect("editing script runs");
        let Some(crate::osm::PrimitiveRef::Way(id)) = app.shell.selection.single() else {
            panic!("the drawn way is selected");
        };
        assert!(app.data().way(id).unwrap().tags.get("highway").is_some());
        assert!(app.dirty);
        render_and_check(&mut app, "editing.png");
    }

    #[test]
    fn renders_way_operations() {
        let mut app = RosmApp::open(&fixture()).expect("fixture parses");
        crate::script::run_script(&mut app, include_str!("../fixtures/ways.script"))
            .expect("way operations script runs");
        assert!(app.dirty);
        assert!(app.shell.selection.len() >= 2, "split selects the chunks");
        render_and_check(&mut app, "ways.png");
    }

    #[test]
    fn renders_an_in_progress_lasso() {
        let mut app = RosmApp::open(&fixture()).expect("fixture parses");
        crate::script::run_script(&mut app, include_str!("../fixtures/lasso.script"))
            .expect("lasso script runs");
        assert_eq!(app.shell.tool, crate::ui::Tool::Lasso);
        assert_eq!(app.lasso.points().len(), 4);
        render_and_check(&mut app, "lasso.png");
    }

    #[test]
    fn a_building_with_a_courtyard_is_filled_not_banded() {
        let fixture =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/building-hole.osm");
        let mut app = RosmApp::open(&fixture).expect("fixture parses");
        app.shell.right_dock_open = false;
        app.map.area_fill_opacity = 1.0;
        app.set_view(52.5030, 13.4008, 17.0);
        let image = render_and_check(&mut app, "building-hole.png");
        let rect = app.last_map_rect.expect("the map was laid out");
        let point = app.map.screen_pos(rect, 52.5030, 13.4008);
        let pixel = image.get_pixel(point.x as u32, point.y as u32).0;
        // Building fill is #cb9999. Without the full-fill fix this point (74 px
        // inside the outer ring) stayed at the black background because the
        // 25 px MapCSS fill band only covers the edge.
        assert!(
            (i32::from(pixel[0]) - 0xcb).abs() <= 20
                && (i32::from(pixel[1]) - 0x99).abs() <= 20
                && (i32::from(pixel[2]) - 0x99).abs() <= 20,
            "expected the building fill at {point:?}, got {pixel:?}"
        );
        // The courtyard remains a hole.
        let hole = app.map.screen_pos(rect, 52.5030, 13.4030);
        let pixel = image.get_pixel(hole.x as u32, hole.y as u32).0;
        assert_eq!(pixel, [0, 0, 0, 255], "the inner ring stays unfilled");
    }

    #[test]
    fn area_fill_opacity_shows_the_imagery_through() {
        let server = crate::layers::test_support::MockTileServer::start(
            crate::layers::test_support::solid_png(256, [240, 0, 240, 255]),
        );
        let fixture =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/building-hole.osm");
        let mut app = RosmApp::open(&fixture).expect("fixture parses");
        app.shell.right_dock_open = false;
        app.set_view(52.5030, 13.4008, 17.0);
        app.layers
            .add_imagery_with(
                &server.url("/{z}/{x}/{y}.png"),
                std::rc::Rc::new(crate::layers::HttpTileFetcher),
            )
            .unwrap();
        crate::layer_dock::place_new_layer(&mut app, crate::layer_dock::LayerRef::Extra(0));
        assert_eq!(app.map.area_fill_opacity, 0.6, "the new default");

        let default_image = render_and_check(&mut app, "area-fill-default.png");
        app.map.area_fill_opacity = 1.0;
        let opaque_image = render_and_check(&mut app, "area-fill-opaque.png");
        let rect = app.last_map_rect.expect("the map was laid out");
        let point = app.map.screen_pos(rect, 52.5030, 13.4008);
        let pixel = |image: &image::RgbaImage| image.get_pixel(point.x as u32, point.y as u32).0;
        let (default, opaque) = (pixel(&default_image), pixel(&opaque_image));
        assert_ne!(default, opaque, "the setting changes the pixels");
        // The building fill is #cb9999; over the magenta imagery the 60% fill
        // keeps more blue and less green than the opaque one.
        assert!(
            default[2] > opaque[2] && default[1] < opaque[1],
            "the imagery shows through at 0.6: default {default:?}, opaque {opaque:?}"
        );
    }

    #[test]
    fn a_diagonal_area_edge_fills_smoothly() {
        // A filled triangle with a shallow diagonal edge: the scanline fill
        // must follow the edge inside every band instead of drawing a stair of
        // axis-aligned rectangles.
        let fixture =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/diagonal-fill.osm");
        let mut app = RosmApp::open(&fixture).expect("fixture parses");
        app.shell.right_dock_open = false;
        app.map.area_fill_opacity = 1.0;
        app.set_view(52.50002, 13.401, 18.0);
        let style = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("fixtures/styles/diagonal-fill.mapcss");
        app.map.style.load_file(&style).expect("style loads");
        let image = render_and_check(&mut app, "diagonal-fill.png");
        let rect = app.last_map_rect.expect("the map was laid out");
        let bottom = app.map.screen_pos(rect, 52.50000, 13.4020);
        let top = app.map.screen_pos(rect, 52.50005, 13.4000);
        let fill = |pixel: &image::Rgba<u8>| {
            let [r, g, b, _] = pixel.0;
            r < 80 && g > 180 && b < 80
        };
        let (y0, y1) = (top.y.min(bottom.y), top.y.max(bottom.y));
        let mut checked = 0;
        let mut errors: Vec<f32> = Vec::new();
        let mut y = y0.ceil() as i32 + 2;
        while (y as f32) < y1 - 2.0 {
            let t = (y as f32 - bottom.y) / (top.y - bottom.y);
            let expected = bottom.x + (top.x - bottom.x) * t;
            let rightmost = (rect.left() as u32..rect.right() as u32)
                .filter(|x| fill(image.get_pixel(*x, y as u32)))
                .max();
            if let Some(right) = rightmost {
                errors.push(right as f32 - expected);
                checked += 1;
            }
            y += 1;
        }
        assert!(checked > 8, "sampled only {checked} rows of the edge");
        // Rasterised pixel rows sit a constant fraction of a band off the true
        // line; a staircase would make that offset jump from band to band.
        let mean = errors.iter().sum::<f32>() / errors.len() as f32;
        let worst = errors
            .iter()
            .map(|error| (error - mean).abs())
            .fold(0.0, f32::max);
        assert!(
            worst < 2.0,
            "the diagonal edge steps by {worst:.1} px around the line (errors {errors:?})"
        );
    }

    #[test]
    fn renders_the_relation_editor() {
        let fixture =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/relation-editor.osm");
        let mut app = RosmApp::open(&fixture).expect("fixture parses");
        app.open_relation_editor(20);
        assert!(app.shell.relation_editor.is_open());
        assert_eq!(app.shell.relation_editor.roles.len(), 5);
        render_and_check(&mut app, "relation-editor.png");
    }

    /// The relation editor must fit its window in every locale and at both
    /// desktop widths: the footer (Close, download, sort, add) is outside the
    /// scrolling member list, so a long translation or a long member list can
    /// no longer push the exit button off the window.
    #[test]
    fn the_relation_editor_fits_its_window_in_every_locale() {
        let fixture =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/relation-editor.osm");
        let dir = std::env::temp_dir().join("rosm-gui-screenshot-test");
        std::fs::create_dir_all(&dir).expect("temp dir");
        let _guard = RENDER_LOCK
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        for code in ["en", "de", "ru", "he", "ar", "zh_CN", "ja"] {
            for (width, height) in [(1280, 800), (1024, 700)] {
                let mut app = RosmApp::open(&fixture).expect("fixture parses");
                crate::script::run_script(
                    &mut app,
                    &format!(
                        "language {code}\nrelation-edit relation:20\nselect node:1\n"
                    ),
                )
                .expect("relation editor script runs");
                let path = dir.join(format!(
                    "relation-editor-{code}-{width}x{height}.png"
                ));
                let problems = render_frame_report(&mut app, width, height, &path)
                    .expect("headless render");
                assert!(
                    problems.is_empty(),
                    "{code} at {width}x{height} has layout problems: {problems:#?}"
                );
            }
        }
        // HiDPI: the same 1024x700 pixels are 683x467 points at 1.5x, the
        // tightest window the editor has to fit.
        let mut app = RosmApp::open(&fixture).expect("fixture parses");
        crate::script::run_script(
            &mut app,
            "language he\nrelation-edit relation:20\nselect node:1\n",
        )
        .expect("relation editor script runs");
        let path = dir.join("relation-editor-he-hidpi.png");
        let problems = render_frame_report_at(&mut app, 1024, 700, 1.5, &path)
            .expect("headless HiDPI render");
        assert!(
            problems.is_empty(),
            "he at 1024x700 @1.5 has layout problems: {problems:#?}"
        );

        // A route with forward/backward members and a broken order, in RTL:
        // the direction column and the route summary wrap inside the window.
        let mut app = RosmApp::open(&fixture).expect("fixture parses");
        crate::script::run_script(
            &mut app,
            "language he\nrelation-edit relation:23\nselect way:12\n",
        )
        .expect("route editor script runs");
        let path = dir.join("relation-editor-route-he.png");
        let problems =
            render_frame_report(&mut app, 1024, 700, &path).expect("headless render");
        assert!(
            problems.is_empty(),
            "route editor he at 1024x700 has layout problems: {problems:#?}"
        );
    }

    #[test]
    fn renders_the_hovered_relation_member() {
        let fixture =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/relation-editor.osm");
        let mut app = RosmApp::open(&fixture).expect("fixture parses");
        app.open_relation_editor(20);
        app.shell.selection.set(crate::osm::PrimitiveRef::Node(1));
        app.shell.relation_editor.hover_member = Some(crate::osm::PrimitiveRef::Way(10));
        render_and_check(&mut app, "relation-hover.png");
        assert_eq!(
            app.map.hover_highlight(),
            Some(crate::osm::PrimitiveRef::Way(10)),
            "the hover survives the window frame so the map can paint it"
        );
    }

    #[test]
    fn renders_every_map_style() {
        let mut app = RosmApp::open(&style_fixture()).expect("style fixture parses");
        app.map.style.select("builtin:JOSM default").unwrap();
        let default = render_and_check(&mut app, "style-default.png");
        app.map.style.select("builtin:Minimal").unwrap();
        let minimal = render_and_check(&mut app, "style-minimal.png");
        let contrast = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("fixtures/styles/contrast.mapcss");
        app.map.style.load_file(&contrast).unwrap();
        let contrast = render_and_check(&mut app, "style-contrast.png");

        let colours = |image: &image::RgbaImage| -> HashSet<[u8; 4]> {
            image.pixels().map(|pixel| pixel.0).collect()
        };
        assert_ne!(
            colours(&default),
            colours(&minimal),
            "the minimal style should paint a different map"
        );
        assert_ne!(
            colours(&minimal),
            colours(&contrast),
            "the loaded style should paint a different map"
        );
        assert_eq!(app.map.style.entries.len(), 3);
    }

    #[test]
    fn renders_an_imagery_layer_over_the_map() {
        let server = crate::layers::test_support::MockTileServer::start(
            crate::layers::test_support::solid_png(256, [240, 0, 240, 255]),
        );
        let mut app = RosmApp::open(&fixture()).expect("fixture parses");
        app.shell.layers_section_open = false;
        app.shell.right_dock_open = false;
        app.layers
            .add_imagery_with(
                &server.url("/{z}/{x}/{y}.png"),
                std::rc::Rc::new(crate::layers::HttpTileFetcher),
            )
            .unwrap();
        let image = render_and_check(&mut app, "imagery.png");

        // The mock tiles are magenta; the map background is dark blue, so a
        // large magenta area proves the imagery layer reached the framebuffer.
        let magenta = image
            .pixels()
            .filter(|pixel| pixel.0[0] > 200 && pixel.0[1] < 70 && pixel.0[2] > 200)
            .count();
        assert!(
            magenta > 50_000,
            "expected the magenta imagery tiles, got {magenta} pixels"
        );
        assert!(!server.request_headers().is_empty(), "tiles were requested");
    }

    #[test]
    fn renders_the_imagery_source_dialog() {
        let mut app = RosmApp::open(&fixture()).expect("fixture parses");
        app.layers.imagery_dialog = true;
        app.layers.imagery_kind = crate::layers::ImageryKind::Wms;
        app.layers.imagery_url = "https://wms.test/geoserver/wms".to_owned();
        app.layers.imagery_wms_layers = "ortho:photo".to_owned();
        app.layers.imagery_wms_styles = "bright".to_owned();
        app.layers.imagery_wms_format = "image/png".to_owned();
        app.layers.imagery_wms_version = "1.3.0".to_owned();
        app.layers.imagery_wms_crs = "EPSG:4326".to_owned();
        render_and_check(&mut app, "imagery-source-dialog.png");
    }

    #[test]
    fn renders_the_download_dialog_over_osm_tiles() {
        let server = crate::layers::test_support::MockTileServer::start(
            crate::layers::test_support::solid_png(256, [240, 0, 240, 255]),
        );
        let mut app = RosmApp::open(&fixture()).expect("fixture parses");
        app.open_download_dialog();
        app.services.download.background = Some(crate::layers::ImageryLayer::new(
            "mock OSM",
            server.url("/{z}/{x}/{y}.png"),
            std::rc::Rc::new(crate::layers::HttpTileFetcher),
        ));
        let clear = render_and_check(&mut app, "download.png");

        // The mock tiles are magenta; the window's overview map proves the
        // download dialog reuses the imagery tile fetching.
        let magenta = |image: &image::RgbaImage| {
            image
                .pixels()
                .filter(|pixel| pixel.0[0] > 200 && pixel.0[1] < 70 && pixel.0[2] > 200)
                .count()
        };
        assert!(
            magenta(&clear) > 20_000,
            "expected magenta OSM tiles in the download dialog, got {} pixels",
            magenta(&clear)
        );
        assert!(!server.request_headers().is_empty(), "tiles were requested");

        // With an extent on the active layer, the overview map shades
        // everything outside it: some pixels darken, the extent itself stays
        // as bright as without the mask.
        let selection = app.services.download.selection;
        app.data_layers.items[0]
            .extent
            .add(rosm_core::model::Bounds {
                min_lat: selection.min_lat,
                min_lon: selection.min_lon,
                max_lat: (selection.min_lat + selection.max_lat) / 2.0,
                max_lon: (selection.min_lon + selection.max_lon) / 2.0,
            });
        let masked = render_and_check(&mut app, "download-extent-mask.png");
        let mut darker = 0;
        let mut same = 0;
        for (before, after) in clear.pixels().zip(masked.pixels()) {
            if before == after {
                same += 1;
            } else if after.0[..3]
                .iter()
                .zip(before.0[..3].iter())
                .all(|(after, before)| after < before)
            {
                darker += 1;
            }
        }
        assert!(darker > 1_000, "the mask shaded only {darker} pixels");
        assert!(same > 1_000, "the mask covered everything");
    }

    #[test]
    fn an_open_file_menu_keeps_labels_and_middle_footways_in_the_screenshot_path() {
        // Headless screenshot path for the owner's menu reproducer: the map
        // has the footways.osm middle ways and a named POI, then the File
        // menu is opened through the same script hook the docs screenshots
        // use. The menu overlay must leave every way and the label painted.
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("fixtures/footway-middle.osm");
        let mut app = RosmApp::open(&fixture).expect("footway fixture parses");
        crate::script::run_script(
            &mut app,
            "view 47.01830775 28.8393785 18\nfile-menu\n",
        )
        .expect("menu screenshot script runs");
        let _image = render_and_check_sized(&mut app, "footway-middle-menu.png", 1280, 800);
        let stats = app.map.last_stats();
        assert_eq!(
            stats.ways_drawn, 6,
            "the open menu must not hide footway/service ways: {:?}",
            stats
        );
        assert!(
            stats.vertices.get(crate::budget::Layer::WayLine).shapes >= 5,
            "the way line layer is still painted: {:?}",
            stats.vertices
        );
        assert!(
            stats.vertices.get(crate::budget::Layer::NodeLabel).shapes > 0,
            "the POI label is still painted while the menu is open: {:?}",
            stats.vertices
        );
    }

    #[test]
    fn renders_the_recovery_dialog() {
        let mut app = RosmApp::open(&fixture()).expect("fixture parses");
        crate::script::run_script(
            &mut app,
            include_str!("../fixtures/recovery.script"),
        )
        .expect("recovery script runs");
        assert!(app.recovery.dialog);
        assert_eq!(app.recovery.entries.len(), 2);
        render_and_check(&mut app, "recovery.png");
    }

    #[test]
    fn renders_the_session_restore_dialog() {
        let mut app = RosmApp::open(&fixture()).expect("fixture parses");
        crate::script::run_script(&mut app, "session-restore-demo\n")
            .expect("session restore script runs");
        assert!(app.recovery.session_prompt);
        render_and_check(&mut app, "session-restore.png");
    }

    #[test]
    fn renders_the_help_browser() {        let mut app = RosmApp::open(&fixture()).expect("fixture parses");
        app.shell.help.open = true;
        app.open_help_topic("getting-started");
        app.shell.help.query = "photo".to_owned();
        render_and_check(&mut app, "help-browser.png");
    }

    #[test]
    fn renders_photo_thumbnails_and_the_viewer() {
        let mut app = RosmApp::open(&fixture()).expect("fixture parses");
        crate::script::run_script(&mut app, include_str!("../fixtures/photos.script"))
            .expect("photos script runs");
        assert_eq!(app.media.entries.len(), 3);
        assert!(app.media.visible);
        render_and_check(&mut app, "photo-thumbnails.png");

        app.media.open_viewer(0);
        assert_eq!(app.media.viewer, Some(0));
        render_and_check(&mut app, "photo-viewer.png");
    }

    #[test]
    fn renders_the_audio_window_with_marker_and_play_head() {
        let mut app = RosmApp::open(&fixture()).expect("fixture parses");
        crate::script::run_script(&mut app, include_str!("../fixtures/audio.script"))
            .expect("audio script runs");
        assert!(app.media.audio_window);
        assert_eq!(app.media.playing, Some(2));
        // The play head is on the track because the recording was placed by
        // the GPX layer.
        let gpx = app.layers.items.iter().find_map(|layer| match layer {
            crate::layers::Layer::Gpx(gpx) => Some(&gpx.gpx),
            _ => None,
        });
        assert!(
            app.media
                .playhead_position(gpx, std::time::Instant::now())
                .is_some()
        );
        render_and_check(&mut app, "audio-window.png");
    }

    #[test]
    fn renders_the_audio_play_head_mid_playback() {
        let mut app = RosmApp::open(&fixture()).expect("fixture parses");
        crate::script::run_script(
            &mut app,
            include_str!("../fixtures/audio-playhead.script"),
        )
        .expect("audio play-head script runs");
        // Stack the two windows on the left so the play head on the track
        // stays visible on the right of the frame.
        app.windows.remember(
            "photos_and_audio",
            egui::Rect::from_min_size(egui::pos2(60.0, 80.0), egui::vec2(420.0, 320.0)),
        );
        app.windows.remember(
            "audio_player",
            egui::Rect::from_min_size(egui::pos2(60.0, 430.0), egui::vec2(420.0, 200.0)),
        );
        assert!(app.media.audio_window);
        assert_eq!(app.shell.tool, crate::ui::Tool::PlayHead);
        assert_eq!(app.media.playing, Some(2));
        let now = std::time::Instant::now();
        assert!((app.media.position_at(now) - 8.0).abs() < 1e-9);
        let gpx = app.layers.items.iter().find_map(|layer| match layer {
            crate::layers::Layer::Gpx(gpx) => Some(&gpx.gpx),
            _ => None,
        });
        let head = app
            .media
            .playhead_position(gpx, now)
            .expect("the play head is on the track");
        // Eight seconds in, between the second and third track point.
        assert!(head.0 > 52.9010 && head.0 < 52.9015, "{head:?}");
        let image = render_and_check_sized(&mut app, "audio-playhead.png", 1280, 800);
        // The play head is actually painted (not hidden under the windows).
        let playhead = crate::map::PLAYHEAD_COLOR;
        let painted = image
            .pixels()
            .filter(|pixel| {
                let [r, g, b, _] = pixel.0;
                (i32::from(r) - i32::from(playhead.r())).abs() < 40
                    && (i32::from(g) - i32::from(playhead.g())).abs() < 40
                    && (i32::from(b) - i32::from(playhead.b())).abs() < 40
            })
            .count();
        assert!(painted > 20, "the play head is painted ({painted} pixels)");
    }

    #[test]
    fn renders_the_rotated_engineering_grid() {
        let mut app = RosmApp::open(&fixture()).expect("fixture parses");
        crate::script::run_script(
            &mut app,
            include_str!("../fixtures/grid-engineering.script"),
        )
        .expect("engineering grid script runs");
        assert!(app.shell.grid.visible);
        assert!(app.shell.grid.engineering);
        assert!((app.shell.grid.rotation_deg - 20.0).abs() < 1e-9);
        render_and_check(&mut app, "grid-engineering.png");
    }

    #[test]
    fn renders_the_collapsed_right_dock_as_a_tab() {
        let mut app = RosmApp::open(&fixture()).expect("fixture parses");
        app.shell.right_dock_open = false;
        let image = render_and_check(&mut app, "dock-collapsed.png");
        let dark = crate::ui::theme::dock_bg(true);
        let light = crate::ui::theme::dock_bg(false);
        // Only the right edge: the tab is the dock-coloured block there.
        let tab: Vec<(u32, u32)> = image
            .enumerate_pixels()
            .filter(|(x, _, _)| x + 60 >= image.width())
            .filter(|(_, _, pixel)| {
                pixel.0[..3] == [dark.r(), dark.g(), dark.b()]
                    || pixel.0[..3] == [light.r(), light.g(), light.b()]
            })
            .map(|(x, y, _)| (x, y))
            .collect();
        assert!(
            tab.len() > 150,
            "expected the collapsed dock tab, got {} pixels",
            tab.len()
        );
        assert!(
            tab.len() < 3000,
            "the collapsed dock tab must not be a full-height strip, got {} pixels",
            tab.len()
        );
        // The tab hugs the top of the right edge instead of being centred.
        let min_y = tab.iter().map(|(_, y)| *y).min().unwrap();
        assert!(min_y < 20, "the tab starts at y={min_y}, not the top");
        let at_top = tab.iter().filter(|(_, y)| *y < 40).count();
        assert!(
            at_top * 2 > tab.len(),
            "only {at_top} of {} tab pixels are at the top",
            tab.len()
        );
    }

    #[test]
    fn bench_reports_timings_and_paint_stats() {
        let _guard = RENDER_LOCK
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let mut app = RosmApp::open(&fixture()).expect("fixture parses");
        app.shell.right_dock_open = false;
        let report = bench_frames(&mut app, 320, 240, 2).expect("bench renders");
        assert_eq!(report.frames.len(), 2);
        assert!(report.average().total() > Duration::ZERO);
        assert!(report.stats.ways > 0);
        assert!(report.stats.nodes > 0);
        assert!(report.shapes > 0);
    }

    /// Renders one 640x480 logical frame headlessly and returns the image plus
    /// the cursor icon the frame asked the platform for.
    fn render_cursor_frame(app: &mut RosmApp) -> (image::RgbaImage, egui::CursorIcon) {
        render_cursor_frame_at(app, 1.0)
    }

    /// [`render_cursor_frame`] at `pixels_per_point`: the physical target grows
    /// with the scale so the logical 640x480 layout is identical at every ppp.
    fn render_cursor_frame_at(
        app: &mut RosmApp,
        pixels_per_point: f32,
    ) -> (image::RgbaImage, egui::CursorIcon) {
        let width = (640.0 * pixels_per_point).round() as u32;
        let height = (480.0 * pixels_per_point).round() as u32;
        let mut renderer = HeadlessRenderer::new_at(width, height, pixels_per_point)
            .expect("headless renderer");
        renderer.render(app).expect("headless render");
        let icon = renderer.last_cursor_icon;
        let pixels = renderer.read_rgba().expect("readback");
        let image = image::RgbaImage::from_raw(width, height, pixels).expect("frame size");
        (image, icon)
    }

    /// Where a case puts the pointer.
    enum PointerChoice {
        Fixed(ForcedPointer),
        /// Somewhere on the map with no node or way under it.
        EmptySpace,
    }

    /// One expected map-cursor state, checked against the pixels it paints.
    struct CursorCase {
        tool: crate::ui::Tool,
        pointer: PointerChoice,
        selected: Option<PrimitiveRef>,
        modifiers: Option<(bool, bool, bool)>,
        base: Base,
        overlay: Option<Overlay>,
        /// The overlay artwork contains JOSM's red marker.
        red_overlay: bool,
    }

    /// The first point of a coarse map grid with nothing to select under it.
    fn empty_map_point(app: &RosmApp) -> egui::Pos2 {
        let rect = app.last_map_rect.expect("the map was laid out");
        let mut y = rect.top() + 10.0;
        while y < rect.bottom() - 10.0 {
            let mut x = rect.left() + 10.0;
            while x < rect.right() - 10.0 {
                let pos = egui::pos2(x, y);
                if SelectCandidate::pick(&app.map, rect, pos, app.data()).is_none() {
                    return pos;
                }
                x += 16.0;
            }
            y += 16.0;
        }
        panic!("no empty point on the map");
    }

    /// Renders the state and a cursor-less baseline, then checks the sprite
    /// around the expected hot spot and the overlay in the southeast corner.
    fn check_cursor_case(case: CursorCase) {
        let _guard = RENDER_LOCK
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let mut app = RosmApp::open(&fixture()).expect("fixture parses");
        app.shell.right_dock_open = false;
        // The pixel assertions check the artwork, not the UI scale
        // preference, so pin the design baseline.
        app.shell.font_size = crate::ui::theme::DESIGN_BODY_SIZE;
        app.shell.tool = case.tool;
        if let Some(selected) = case.selected {
            app.shell.selection.set(selected);
        }
        app.forced_modifiers = case.modifiers;

        // The baseline places the pointer outside the map: the same frame
        // without any cursor (or hover highlight).
        app.forced_pointer = Some(ForcedPointer::Screen(egui::pos2(-10.0, -10.0)));
        let (baseline, _) = render_cursor_frame(&mut app);
        let target = match case.pointer {
            PointerChoice::Fixed(pointer) => pointer,
            PointerChoice::EmptySpace => ForcedPointer::Screen(empty_map_point(&app)),
        };
        app.forced_pointer = Some(target);
        let (image, icon) = render_cursor_frame(&mut app);

        assert_eq!(
            icon,
            egui::CursorIcon::None,
            "a painted cursor hides the system cursor"
        );
        let rect = app.last_map_rect.expect("the map was laid out");
        let pointer = target
            .resolve(&app.map, rect, app.data())
            .expect("the scripted pointer resolves");
        let layout =
            MapCursor::new(case.base, case.overlay).layout_scaled(pointer, app.shell.chrome_scale());
        assert_eq!(layout.hotspot_pos(), pointer, "the hot spot sits on the pointer");

        let width = image.width();
        let height = image.height();
        let x0 = layout.base.left().max(0.0) as u32;
        let x1 = layout.base.right().min(width as f32) as u32;
        let y0 = layout.base.top().max(0.0) as u32;
        let y1 = layout.base.bottom().min(height as f32) as u32;
        let mut changed = 0;
        let mut near_hotspot = 0;
        let mut overlay_changed = 0;
        let mut red = 0;
        for y in y0..y1 {
            for x in x0..x1 {
                let before = baseline.get_pixel(x, y).0;
                let after = image.get_pixel(x, y).0;
                let difference = (0..4)
                    .map(|channel| before[channel].abs_diff(after[channel]))
                    .max()
                    .unwrap_or(0);
                if difference <= 8 {
                    continue;
                }
                changed += 1;
                let pos = egui::pos2(x as f32 + 0.5, y as f32 + 0.5);
                if pos.distance(layout.hotspot_pos()) <= 10.0 {
                    near_hotspot += 1;
                }
                if layout.overlay.is_some_and(|overlay| overlay.contains(pos)) {
                    overlay_changed += 1;
                    // At a small UI scale the red marker is a handful of
                    // antialiased pixels, so compare the channels rather
                    // than requiring full saturation.
                    if after[0] > 110
                        && i32::from(after[0]) - i32::from(after[1].max(after[2])) > 40
                    {
                        red += 1;
                    }
                }
            }
        }
        assert!(
            changed > 20,
            "only {changed} pixels of the cursor were painted"
        );
        assert!(
            near_hotspot > 0,
            "the cursor is not anchored at the hot spot"
        );
        if case.overlay.is_some() {
            assert!(
                overlay_changed > 5,
                "only {overlay_changed} overlay pixels were painted"
            );
        }
        if case.red_overlay {
            assert!(red > 0, "the overlay's red marker is missing");
        }
    }

    #[test]
    fn cursor_select_empty_space_paints_the_selection_rectangle() {
        check_cursor_case(CursorCase {
            tool: crate::ui::Tool::Select,
            pointer: PointerChoice::EmptySpace,
            selected: None,
            modifiers: None,
            base: Base::Normal,
            overlay: Some(Overlay::Selection),
            red_overlay: false,
        });
    }

    #[test]
    fn cursor_select_node_paints_the_node_marker() {
        check_cursor_case(CursorCase {
            tool: crate::ui::Tool::Select,
            pointer: PointerChoice::Fixed(ForcedPointer::Primitive(PrimitiveRef::Node(-128338))),
            selected: None,
            modifiers: None,
            base: Base::Normal,
            overlay: Some(Overlay::SelectNode),
            red_overlay: true,
        });
    }

    #[test]
    fn cursor_select_way_paints_the_way_marker() {
        check_cursor_case(CursorCase {
            tool: crate::ui::Tool::Select,
            pointer: PointerChoice::Fixed(ForcedPointer::Primitive(PrimitiveRef::Way(-103749))),
            selected: None,
            modifiers: None,
            base: Base::Normal,
            overlay: Some(Overlay::SelectWay),
            red_overlay: true,
        });
    }

    #[test]
    fn cursor_select_node_with_shift_paints_the_add_marker() {
        check_cursor_case(CursorCase {
            tool: crate::ui::Tool::Select,
            pointer: PointerChoice::Fixed(ForcedPointer::Primitive(PrimitiveRef::Node(-128338))),
            selected: None,
            modifiers: Some((true, false, false)),
            base: Base::Normal,
            overlay: Some(Overlay::SelectNodeAdd),
            red_overlay: true,
        });
    }

    #[test]
    fn cursor_select_selected_way_with_ctrl_paints_the_remove_marker() {
        check_cursor_case(CursorCase {
            tool: crate::ui::Tool::Select,
            pointer: PointerChoice::Fixed(ForcedPointer::Primitive(PrimitiveRef::Way(-103749))),
            selected: Some(PrimitiveRef::Way(-103749)),
            modifiers: Some((false, true, false)),
            base: Base::Normal,
            overlay: Some(Overlay::SelectWayRemove),
            red_overlay: true,
        });
    }

    #[test]
    fn cursor_draw_empty_space_paints_the_crosshair() {
        check_cursor_case(CursorCase {
            tool: crate::ui::Tool::Add,
            pointer: PointerChoice::EmptySpace,
            selected: None,
            modifiers: None,
            base: Base::Crosshair,
            overlay: None,
            red_overlay: false,
        });
    }

    #[test]
    fn cursor_draw_over_node_paints_the_join_node_glyph() {
        check_cursor_case(CursorCase {
            tool: crate::ui::Tool::Add,
            pointer: PointerChoice::Fixed(ForcedPointer::Primitive(PrimitiveRef::Node(-128338))),
            selected: None,
            modifiers: None,
            base: Base::Crosshair,
            overlay: Some(Overlay::JoinNode),
            red_overlay: true,
        });
    }

    #[test]
    fn cursor_draw_over_way_paints_the_join_way_glyph() {
        check_cursor_case(CursorCase {
            tool: crate::ui::Tool::Add,
            pointer: PointerChoice::Fixed(ForcedPointer::Primitive(PrimitiveRef::Way(-103749))),
            selected: None,
            modifiers: None,
            base: Base::Crosshair,
            overlay: Some(Overlay::JoinWay),
            red_overlay: true,
        });
    }

    #[test]
    fn headless_screenshots_paint_no_cursor_without_a_scripted_pointer() {
        let _guard = RENDER_LOCK
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let mut app = RosmApp::open(&fixture()).expect("fixture parses");
        app.shell.right_dock_open = false;
        let (plain, icon) = render_cursor_frame(&mut app);
        assert_eq!(icon, egui::CursorIcon::Default);
        // Placing the pointer where the real headless pointer already is must
        // change the frame: otherwise the plain frame already had a cursor.
        app.forced_pointer = Some(ForcedPointer::Screen(egui::pos2(320.0, 240.0)));
        let (with_cursor, icon) = render_cursor_frame(&mut app);
        assert_eq!(icon, egui::CursorIcon::None);
        let changed = plain
            .pixels()
            .zip(with_cursor.pixels())
            .filter(|(before, after)| {
                (0..4)
                    .map(|channel| before.0[channel].abs_diff(after.0[channel]))
                    .max()
                    .unwrap_or(0)
                    > 8
            })
            .count();
        assert!(changed > 20, "the plain frame already showed a cursor");
    }

    /// The bounding box of the pixels that changed between two frames.
    fn changed_bbox(
        before: &image::RgbaImage,
        after: &image::RgbaImage,
    ) -> Option<egui::Rect> {
        assert_eq!(before.dimensions(), after.dimensions());
        let (mut min_x, mut min_y) = (u32::MAX, u32::MAX);
        let (mut max_x, mut max_y) = (0, 0);
        for (x, y, pixel) in after.enumerate_pixels() {
            let old = before.get_pixel(x, y).0;
            let difference = (0..4)
                .map(|channel| old[channel].abs_diff(pixel.0[channel]))
                .max()
                .unwrap_or(0);
            if difference > 8 {
                min_x = min_x.min(x);
                min_y = min_y.min(y);
                max_x = max_x.max(x);
                max_y = max_y.max(y);
            }
        }
        (min_x != u32::MAX).then(|| {
            egui::Rect::from_min_max(
                egui::pos2(min_x as f32, min_y as f32),
                egui::pos2(max_x as f32 + 1.0, max_y as f32 + 1.0),
            )
        })
    }

    /// The changed-pixel box of the composed cursor at `ppp`, with the same
    /// logical pointer target and the same logical 640x480 layout every time.
    fn cursor_bbox_at(ppp: f32, target: egui::Pos2) -> egui::Rect {
        let mut app = RosmApp::open(&fixture()).expect("fixture parses");
        app.shell.right_dock_open = false;
        app.shell.tool = crate::ui::Tool::Select;
        // A baseline with the pointer off the map paints no cursor.
        app.forced_pointer = Some(ForcedPointer::Screen(egui::pos2(-10.0, -10.0)));
        let (baseline, _) = render_cursor_frame_at(&mut app, ppp);
        app.forced_pointer = Some(ForcedPointer::Screen(target));
        let (painted, _) = render_cursor_frame_at(&mut app, ppp);
        changed_bbox(&baseline, &painted).expect("the cursor painted")
    }

    #[test]
    fn the_map_cursor_stays_32_logical_points_at_2x() {
        let _guard = RENDER_LOCK
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let mut probe = RosmApp::open(&fixture()).expect("fixture parses");
        probe.shell.right_dock_open = false;
        let mut renderer = HeadlessRenderer::new(640, 480).expect("headless renderer");
        renderer.render(&mut probe).expect("headless render");
        let target = empty_map_point(&probe);

        let one = cursor_bbox_at(1.0, target);
        let two = cursor_bbox_at(2.0, target);
        // The vector artwork is rasterised at the target scale: at 2x it
        // covers twice the pixels in each direction, not a 32 px bitmap
        // stretched over a 64 px box.
        assert!(one.width() > 10.0 && one.height() > 10.0, "{one:?}");
        assert!(
            (two.width() - 2.0 * one.width()).abs() <= 3.0,
            "1x {one:?} vs 2x {two:?}"
        );
        assert!(
            (two.height() - 2.0 * one.height()).abs() <= 3.0,
            "1x {one:?} vs 2x {two:?}"
        );
        // The hot spot is still the pointer: it is expressed in logical
        // points, so the raster scale cannot move it.
        let layout = MapCursor::new(Base::Normal, Some(Overlay::Selection)).layout(target);
        assert_eq!(layout.hotspot_pos(), target);
        assert_eq!(layout.base.size(), egui::Vec2::splat(crate::cursor::CURSOR_SIZE));
    }

    #[test]
    fn the_shell_lays_out_in_logical_points_at_2x() {
        let _guard = RENDER_LOCK
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let one = {
            let mut app = RosmApp::open(&fixture()).expect("fixture parses");
            let mut renderer = HeadlessRenderer::new(640, 480).expect("headless renderer");
            renderer.render(&mut app).expect("headless render");
            (
                app.last_map_rect.expect("the map was laid out"),
                renderer
                    .context
                    .style_of(egui::Theme::Dark)
                    .text_styles[&egui::TextStyle::Body]
                    .size,
            )
        };
        let two = {
            let mut app = RosmApp::open(&fixture()).expect("fixture parses");
            let mut renderer =
                HeadlessRenderer::new_at(1280, 960, 2.0).expect("headless renderer");
            renderer.render(&mut app).expect("headless render");
            assert_eq!(renderer.context.pixels_per_point(), 2.0);
            (
                app.last_map_rect.expect("the map was laid out"),
                renderer
                    .context
                    .style_of(egui::Theme::Dark)
                    .text_styles[&egui::TextStyle::Body]
                    .size,
            )
        };
        // The same 640x480 logical window: the dock, toolbar and fonts keep
        // their logical sizes, and only the physical pixel count doubles.
        assert!(
            (one.0.min - two.0.min).length() < 1.0
                && (one.0.max - two.0.max).length() < 1.0,
            "1x map {:?} vs 2x map {:?}",
            one.0,
            two.0
        );
        assert_eq!(one.1, two.1, "font sizes are in points");
        assert_eq!(two.1, 9.0);
    }

    #[test]
    fn a_pointer_outside_the_map_keeps_the_system_cursor() {
        let _guard = RENDER_LOCK
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let mut app = RosmApp::open(&fixture()).expect("fixture parses");
        app.shell.right_dock_open = false;
        app.shell.tool = crate::ui::Tool::Select;
        // The right dock starts at the map's right edge.
        app.forced_pointer = Some(ForcedPointer::Screen(egui::pos2(639.0, 10.0)));
        let (_, icon) = render_cursor_frame(&mut app);
        assert_eq!(
            icon,
            egui::CursorIcon::Default,
            "outside the map the normal system cursor returns"
        );
    }

    #[test]
    fn the_system_map_cursor_keeps_the_tool_icon_and_paints_no_sprite() {
        let _guard = RENDER_LOCK
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let mut app = RosmApp::open(&fixture()).expect("fixture parses");
        app.shell.right_dock_open = false;
        app.shell.tool = crate::ui::Tool::Select;
        app.map_cursor.preference = Some(crate::cursor::MapCursorMode::System);
        app.forced_pointer = Some(ForcedPointer::Screen(egui::pos2(320.0, 240.0)));
        let (system, icon) = render_cursor_frame(&mut app);
        assert_eq!(
            icon,
            egui::CursorIcon::Grab,
            "System keeps the ordinary tool cursor and never hides it"
        );
        // The same pointer with the custom sprite hides the pointer and paints
        // the JOSM artwork instead: the two frames differ around the pointer.
        app.map_cursor.preference = Some(crate::cursor::MapCursorMode::Custom);
        let (custom, icon) = render_cursor_frame(&mut app);
        assert_eq!(icon, egui::CursorIcon::None);
        let changed = system
            .pixels()
            .zip(custom.pixels())
            .filter(|(before, after)| {
                (0..4)
                    .map(|channel| before.0[channel].abs_diff(after.0[channel]))
                    .max()
                    .unwrap_or(0)
                    > 8
            })
            .count();
        assert!(changed > 20, "the custom sprite changed only {changed} pixels");
    }

    // ---- interleaved layer stack -------------------------------------------------

    const INTERLEAVE_LAT: f64 = 52.9000;
    const INTERLEAVE_LON: f64 = 8.4000;
    const INTERLEAVE_OUTSIDE_LON: f64 = 8.3985;

    fn interleave_fixture() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/interleave.osm")
    }

    fn interleave_gpx() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/interleave.gpx")
    }

    /// The interleave fixture at a fixed view, without the right dock so the
    /// map keeps most of the frame. Node symbols are off: the fixture's centre
    /// node would otherwise sit exactly on the sampled point.
    fn interleave_app() -> RosmApp {
        let mut app = RosmApp::open(&interleave_fixture()).expect("fixture parses");
        app.shell.right_dock_open = false;
        app.set_view(INTERLEAVE_LAT, INTERLEAVE_LON, 18.0);
        app.map.show_nodes = false;
        app
    }

    /// Adds the GPX track crossing the building. A new dock row goes on top.
    fn add_interleave_gpx(app: &mut RosmApp) -> crate::layer_dock::LayerRef {
        let layer = crate::layers::GpxLayer::from_file(&interleave_gpx()).expect("gpx parses");
        app.layers.items.push(crate::layers::Layer::Gpx(layer));
        app.sync_layer_order();
        crate::layer_dock::LayerRef::Extra(app.layers.items.len() - 1)
    }

    /// The map pixel at a geographic position, after a render laid the map out.
    fn map_pixel(app: &RosmApp, lat: f64, lon: f64) -> egui::Pos2 {
        let rect = app.last_map_rect.expect("the map was laid out");
        app.map.screen_pos(rect, lat, lon)
    }

    /// The smallest per-channel distance to `colour` in a 5x5 square around
    /// `pos`, so a one-pixel line is found even when it sits between rows.
    fn colour_distance(image: &image::RgbaImage, pos: egui::Pos2, colour: egui::Color32) -> i32 {
        let mut best = i32::MAX;
        for dy in -2i32..=2 {
            for dx in -2i32..=2 {
                let (x, y) = (pos.x as i32 + dx, pos.y as i32 + dy);
                if x < 0 || y < 0 || x >= image.width() as i32 || y >= image.height() as i32 {
                    continue;
                }
                let pixel = image.get_pixel(x as u32, y as u32).0;
                let distance = [pixel[0], pixel[1], pixel[2]]
                    .iter()
                    .zip([colour.r(), colour.g(), colour.b()].iter())
                    .map(|(actual, expected)| (*actual as i32 - *expected as i32).abs())
                    .max()
                    .unwrap_or(0);
                best = best.min(distance);
            }
        }
        best
    }

    #[test]
    fn the_dock_order_decides_whether_gpx_or_data_wins() {
        let mut app = interleave_app();
        let gpx = add_interleave_gpx(&mut app);
        let gpx_above = render_and_check(&mut app, "interleave-gpx-above.png");
        let pos = map_pixel(&app, INTERLEAVE_LAT, INTERLEAVE_LON);
        assert!(
            colour_distance(&gpx_above, pos, crate::map::GPX_COLOR) < 40,
            "with GPX above data the track wins, pixel {:?}",
            gpx_above.get_pixel(pos.x as u32, pos.y as u32).0
        );

        assert!(crate::layer_dock::move_layer(&mut app, gpx, 1));
        let data_above = render_and_check(&mut app, "interleave-data-above.png");
        assert!(
            colour_distance(&data_above, pos, crate::map::GPX_COLOR) > 60,
            "with data above GPX the building hides the track, pixel {:?}",
            data_above.get_pixel(pos.x as u32, pos.y as u32).0
        );
        // The track is still painted where the building does not cover it.
        let outside = map_pixel(&app, INTERLEAVE_LAT, INTERLEAVE_OUTSIDE_LON);
        assert!(
            colour_distance(&data_above, outside, crate::map::GPX_COLOR) < 40,
            "the track is drawn below the data, not dropped"
        );
    }

    #[test]
    fn imagery_over_data_hides_it_and_data_over_imagery_shows_it() {
        let server = crate::layers::test_support::MockTileServer::start(
            crate::layers::test_support::solid_png(256, [240, 0, 240, 255]),
        );
        let mut app = interleave_app();
        app.layers
            .add_imagery_with(
                &server.url("/{z}/{x}/{y}.png"),
                std::rc::Rc::new(crate::layers::HttpTileFetcher),
            )
            .unwrap();
        app.sync_layer_order();
        let magenta = egui::Color32::from_rgb(240, 0, 240);
        let imagery_above = render_and_check(&mut app, "interleave-imagery-above.png");
        let pos = map_pixel(&app, INTERLEAVE_LAT, INTERLEAVE_LON);
        assert!(
            colour_distance(&imagery_above, pos, magenta) < 30,
            "imagery above data covers it, pixel {:?}",
            imagery_above.get_pixel(pos.x as u32, pos.y as u32).0
        );

        assert!(crate::layer_dock::move_layer(
            &mut app,
            crate::layer_dock::LayerRef::Extra(0),
            1
        ));
        let data_above = render_and_check(&mut app, "interleave-data-over-imagery.png");
        assert!(
            colour_distance(&data_above, pos, magenta) > 60,
            "data above imagery shows the building, pixel {:?}",
            data_above.get_pixel(pos.x as u32, pos.y as u32).0
        );
    }

    #[test]
    fn notes_interleave_above_and_below_data() {
        let mut app = interleave_app();
        app.services.notes.notes.push(rosm_core::api::Note {
            id: 7,
            lat: INTERLEAVE_LAT,
            lon: INTERLEAVE_LON,
            status: "open".to_owned(),
            comments: Vec::new(),
        });
        app.services.notes.visible = true;
        app.sync_layer_order();
        let notes_above = render_and_check(&mut app, "interleave-notes-above.png");
        let pos = map_pixel(&app, INTERLEAVE_LAT, INTERLEAVE_LON);
        assert!(
            colour_distance(&notes_above, pos, crate::map::NOTE_OPEN_COLOR) < 30,
            "notes above data draw their marker, pixel {:?}",
            notes_above.get_pixel(pos.x as u32, pos.y as u32).0
        );

        assert!(crate::layer_dock::move_layer(
            &mut app,
            crate::layer_dock::LayerRef::Notes,
            1
        ));
        let data_above = render_and_check(&mut app, "interleave-data-over-notes.png");
        assert!(
            colour_distance(&data_above, pos, crate::map::NOTE_OPEN_COLOR) > 45,
            "data above notes hides the marker, pixel {:?}",
            data_above.get_pixel(pos.x as u32, pos.y as u32).0
        );
    }

    #[test]
    fn a_click_through_gpx_still_selects_the_data_object() {
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0));
        // Nodes stay visible here: the pick target is the centre node.
        let mut app = RosmApp::open(&interleave_fixture()).expect("fixture parses");
        app.set_view(INTERLEAVE_LAT, INTERLEAVE_LON, 18.0);
        add_interleave_gpx(&mut app);
        assert_eq!(
            crate::layer_dock::order(&app)[0],
            crate::layer_dock::LayerRef::Extra(0),
            "the GPX layer is on top"
        );
        let pos = app.map.screen_pos(rect, INTERLEAVE_LAT, INTERLEAVE_LON);
        app.canvas_click(rect, pos, false, false);
        assert_eq!(
            app.shell.selection.single(),
            Some(PrimitiveRef::Node(100)),
            "GPX is not pickable, so the data node below it is selected"
        );
    }

    #[test]
    fn the_cursor_paints_above_every_layer() {
        let _guard = RENDER_LOCK
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let server = crate::layers::test_support::MockTileServer::start(
            crate::layers::test_support::solid_png(256, [240, 0, 240, 255]),
        );
        let mut app = interleave_app();
        add_interleave_gpx(&mut app);
        app.layers
            .add_imagery_with(
                &server.url("/{z}/{x}/{y}.png"),
                std::rc::Rc::new(crate::layers::HttpTileFetcher),
            )
            .unwrap();
        app.sync_layer_order();
        app.shell.tool = crate::ui::Tool::Select;
        app.forced_pointer = Some(ForcedPointer::Screen(egui::pos2(-10.0, -10.0)));
        let (baseline, _) = render_cursor_frame(&mut app);
        let target = app.last_map_rect.expect("the map was laid out").center();
        app.forced_pointer = Some(ForcedPointer::Screen(target));
        let (with_cursor, _) = render_cursor_frame(&mut app);
        let changed = baseline
            .pixels()
            .zip(with_cursor.pixels())
            .enumerate()
            .filter(|(index, (before, after))| {
                let (x, y) = (
                    (*index as u32 % baseline.width()) as f32,
                    (*index as u32 / baseline.width()) as f32,
                );
                egui::pos2(x, y).distance(target) <= 24.0
                    && (0..4)
                        .map(|channel| before.0[channel].abs_diff(after.0[channel]))
                        .max()
                        .unwrap_or(0)
                        > 8
            })
            .count();
        assert!(
            changed > 20,
            "only {changed} cursor pixels painted over the layers"
        );
    }

    #[test]
    fn the_plugin_preview_paints_above_every_layer() {
        let server = crate::layers::test_support::MockTileServer::start(
            crate::layers::test_support::solid_png(256, [240, 0, 240, 255]),
        );
        let mut app = interleave_app();
        add_interleave_gpx(&mut app);
        app.layers
            .add_imagery_with(
                &server.url("/{z}/{x}/{y}.png"),
                std::rc::Rc::new(crate::layers::HttpTileFetcher),
            )
            .unwrap();
        app.sync_layer_order();
        let circle = rosm_core::plugin::PreviewCircle {
            center: (INTERLEAVE_LAT, INTERLEAVE_LON),
            radius_m: 50.0,
        };
        app.plugin_preview = Some(rosm_core::plugin::MapModePreview {
            circle: Some(circle),
            ..Default::default()
        });
        let image = render_and_check(&mut app, "interleave-plugin-preview.png");
        let rect = app.last_map_rect.expect("the map was laid out");
        let (center, radius) = app.plugin_circle_screen(rect, &circle);
        let mut hits = 0;
        for step in 0..72 {
            let angle = step as f32 / 72.0 * std::f32::consts::TAU;
            let expected = center + egui::vec2(angle.cos(), angle.sin()) * radius;
            if colour_distance(&image, expected, crate::ui::theme::ACCENT) < 60 {
                hits += 1;
            }
        }
        assert!(
            hits > 30,
            "only {hits} of 72 plugin preview circle samples were painted"
        );
    }

    /// The text the normal Server preferences actually draw, collected from
    /// egui's frame shapes without needing a GPU. Used to prove built-in OAuth
    /// credentials stay out of the non-advanced UI.
    fn server_preferences_text(app: &mut RosmApp) -> String {
        let ctx = egui::Context::default();
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(560.0, 720.0),
            )),
            ..Default::default()
        };
        let mut warmup = ctx.run_ui(input.clone(), |ui| {
            crate::ui::services::oauth_body(app, ui);
        });
        warmup.textures_delta.clear();
        // A second pass lays text out with the font atlas ready.
        let mut output = ctx.run_ui(input, |ui| {
            crate::ui::services::oauth_body(app, ui);
        });
        let mut found = Vec::new();
        collect_text_shapes(&output.shapes, &mut found);
        let text = found
            .iter()
            .map(|(_, text)| text.galley.text().to_owned())
            .collect::<Vec<_>>()
            .join("\n");
        output.textures_delta.clear();
        text
    }

    #[test]
    fn normal_server_preferences_never_show_builtin_oauth_credentials() {
        let mut app = RosmApp::open(&fixture()).expect("fixture parses");
        let text = server_preferences_text(&mut app);
        assert!(text.contains("OSM API"), "{text}");
        assert!(text.contains("Open authorization page"), "{text}");
        assert!(text.contains("Advanced OAuth settings"), "{text}");
        for forbidden in [
            "edPII614",
            "QZt6n1",
            "SWnmRD4",
            "Client id",
            "Client secret",
        ] {
            assert!(!text.contains(forbidden), "normal view shows {forbidden:?}: {text}");
        }

        // Seeding the custom-application fields for the dev server fills only
        // endpoints/redirect/scope, never built-in credentials, and the
        // collapsed normal view still never renders a secret.
        app.services.settings.oauth_use_defaults = false;
        app.services.settings.api_url = rosm_core::api::OSM_API_DEV_MASTER.to_owned();
        app.services.settings.authorize_url.clear();
        app.services.settings.token_url.clear();
        app.services.settings.seed_custom_oauth_fields();
        assert_eq!(
            app.services.settings.authorize_url,
            "https://master.apis.dev.openstreetmap.org/oauth2/authorize"
        );
        assert!(
            app.services.settings.client_id.is_empty(),
            "no built-in client id is copied into the advanced field"
        );
        assert!(
            app.services.settings.client_secret.is_empty(),
            "no built-in secret is copied into the advanced field"
        );
        let text = server_preferences_text(&mut app);
        for forbidden in ["edPII614", "-QZt6n1", "SWnmRD4"] {
            assert!(!text.contains(forbidden), "normal view shows {forbidden:?}: {text}");
        }
    }
}
