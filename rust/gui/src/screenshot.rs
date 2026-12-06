//! Headless one-frame renderer used to prove the map draws without a window.
//!
//! It runs the same [`RosmApp::ui`] code the interactive window runs, tessellates
//! the resulting egui shapes and rasterises them with `egui-wgpu` into an
//! offscreen texture, then reads the texture back and writes a PNG.

use std::path::Path;

use crate::app::RosmApp;

/// Renders one frame of `app` at `width`x`height` and saves it as a PNG.
pub fn render_frame(
    app: &mut RosmApp,
    width: u32,
    height: u32,
    path: &Path,
) -> Result<(), Box<dyn std::error::Error>> {
    let width = width.max(1);
    let height = height.max(1);

    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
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

    let ctx = egui::Context::default();
    ctx.set_pixels_per_point(1.0);
    let screen_rect =
        egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width as f32, height as f32));
    let mut raw_input = egui::RawInput {
        screen_rect: Some(screen_rect),
        ..Default::default()
    };
    // Put the pointer over the map so the status bar has a cursor position.
    raw_input
        .events
        .push(egui::Event::PointerMoved(screen_rect.center()));

    // Two passes: the first lays the panels out, the second draws with the
    // cursor position the first pass discovered.
    let mut renderer =
        egui_wgpu::Renderer::new(&device, format, egui_wgpu::RendererOptions::PREDICTABLE);

    let first = ctx.run_ui(raw_input.clone(), |ui| app.show(ui));
    let mut first_textures = first.textures_delta;
    for (id, deltas) in &first_textures.set {
        for delta in deltas {
            renderer.update_texture(&device, &queue, *id, delta);
        }
    }
    first_textures.clear();

    let output = ctx.run_ui(raw_input, |ui| app.show(ui));
    let mut textures_delta = output.textures_delta;
    for (id, deltas) in &textures_delta.set {
        for delta in deltas {
            renderer.update_texture(&device, &queue, *id, delta);
        }
    }
    let paint_jobs = ctx.tessellate(output.shapes, output.pixels_per_point);
    let screen_descriptor = egui_wgpu::ScreenDescriptor {
        size_in_pixels: [width, height],
        pixels_per_point: output.pixels_per_point,
    };
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("rosm-gui screenshot encoder"),
    });
    let user_commands = renderer.update_buffers(
        &device,
        &queue,
        &mut encoder,
        &paint_jobs,
        &screen_descriptor,
    );
    {
        let pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("rosm-gui screenshot pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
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
        renderer.render(&mut pass.forget_lifetime(), &paint_jobs, &screen_descriptor);
    }

    let bytes_per_pixel = 4u32;
    let unpadded_bytes_per_row = width * bytes_per_pixel;
    let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    let padded_bytes_per_row = unpadded_bytes_per_row.div_ceil(align) * align;
    let output_buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("rosm-gui screenshot readback"),
        size: u64::from(padded_bytes_per_row) * u64::from(height),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: &texture,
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
    queue.submit(
        user_commands
            .into_iter()
            .chain(std::iter::once(encoder.finish())),
    );

    for id in &textures_delta.free {
        renderer.free_texture(id);
    }
    textures_delta.clear();

    let slice = output_buffer.slice(..);
    let (sender, receiver) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |result| {
        let _ = sender.send(result);
    });
    device.poll(wgpu::PollType::wait_indefinitely())?;
    receiver.recv()??;
    let mapped = slice.get_mapped_range()?;

    let mut pixels = Vec::with_capacity((width * height * bytes_per_pixel) as usize);
    for row in 0..height {
        let start = (row * padded_bytes_per_row) as usize;
        pixels.extend_from_slice(&mapped[start..start + unpadded_bytes_per_row as usize]);
    }
    drop(mapped);
    output_buffer.unmap();

    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    image::save_buffer(path, &pixels, width, height, image::ColorType::Rgba8)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;
    use std::sync::Mutex;

    /// The software GPU adapter is shared by the tests in this binary; render
    /// one frame at a time so two wgpu devices do not fight over memory.
    static RENDER_LOCK: Mutex<()> = Mutex::new(());

    fn fixture() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/crossingWays.osm")
    }

    fn render_and_check(app: &mut RosmApp, name: &str) -> image::RgbaImage {
        let _guard = RENDER_LOCK
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let dir = std::env::temp_dir().join("rosm-gui-screenshot-test");
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join(name);

        render_frame(app, 640, 480, &path).expect("headless render");

        let image = image::open(&path).expect("png decodes").to_rgba8();
        assert_eq!(image.dimensions(), (640, 480));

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

    #[test]
    fn renders_the_fixture_to_a_non_blank_png() {
        let mut app = RosmApp::open(&fixture()).expect("fixture parses");
        render_and_check(&mut app, "map.png");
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
}
