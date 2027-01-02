//! Headless backend using Pixman software renderer
//!
//! Replaces winit backend with a headless renderer that exports
//! framebuffer pixels for GStreamer appsrc ingestion.

use log::{info, warn};
use pixman::Image;
use smithay::{
    backend::allocator::Fourcc as DrmFourcc,
    backend::renderer::{
        damage::OutputDamageTracker,
        element::{
            surface::WaylandSurfaceRenderElement, AsRenderElements, Element, Id, RenderElement,
        },
        pixman::{PixmanError, PixmanFrame, PixmanRenderer},
        utils::{CommitCounter, OpaqueRegions},
        Bind, ExportMem, Offscreen,
    },
    desktop::{space::render_output, Window},
    output::{Mode, Output, PhysicalProperties, Subpixel},
    utils::{Buffer, Physical, Point, Rectangle, Scale, Size, Transform},
};

// render_elements scales the positions in a surface tree. The damage tracker
// asks for sizes separately, passing one output scale for the whole scene.
// Use the same per-window scale for both, including fractional subsurfaces.
struct WindowElement {
    surface: WaylandSurfaceRenderElement<PixmanRenderer>,
    scale: Scale<f64>,
}

impl Element for WindowElement {
    fn id(&self) -> &Id {
        self.surface.id()
    }
    fn current_commit(&self) -> CommitCounter {
        self.surface.current_commit()
    }
    fn src(&self) -> Rectangle<f64, Buffer> {
        self.surface.src()
    }
    fn transform(&self) -> Transform {
        self.surface.transform()
    }
    fn geometry(&self, _: Scale<f64>) -> Rectangle<i32, Physical> {
        self.surface.geometry(self.scale)
    }
    fn opaque_regions(&self, _: Scale<f64>) -> OpaqueRegions<i32, Physical> {
        self.surface.opaque_regions(self.scale)
    }
}

impl RenderElement<PixmanRenderer> for WindowElement {
    fn draw(
        &self,
        frame: &mut PixmanFrame<'_, '_>,
        src: Rectangle<f64, Buffer>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        opaque: &[Rectangle<i32, Physical>],
    ) -> Result<(), PixmanError> {
        self.surface.draw(frame, src, dst, damage, opaque)
    }
}

/// The windows as the desktop shows them, front to back.
fn window_elements(
    renderer: &mut PixmanRenderer,
    output: &Output,
    state: &super::Compositor,
    output_scale: f64,
) -> Option<Vec<WindowElement>> {
    let output = state.space.output_geometry(output)?;
    let mut elements = Vec::new();
    for window in state.space.elements().rev() {
        let view = state.window_view(window);
        let origin = (state.space.element_location(window)? - window.geometry().loc).to_f64();
        let location = view.map_or(origin, |v| v.output(origin)) - output.loc.to_f64();
        let location = location.to_physical(output_scale).to_i32_round();
        let scale = Scale::from(output_scale * view.map_or(1., |v| v.scale));
        let tree = window.render_elements(renderer, location, scale, 1.0);
        elements.extend(
            tree.into_iter()
                .map(|surface| WindowElement { surface, scale }),
        );
    }
    Some(elements)
}

/// Headless backend that renders to an in-memory Pixman buffer
pub struct HeadlessBackend {
    renderer: PixmanRenderer,
    buffer: Image<'static, 'static>,
    output: Output,
    damage_tracker: OutputDamageTracker,
    width: u32,
    height: u32,
}

pub struct PreparedResize {
    buffer: Image<'static, 'static>,
    width: u32,
    height: u32,
}

impl HeadlessBackend {
    /// Create a new headless backend with the given dimensions
    pub fn new(width: u32, height: u32, scale: f64) -> Result<Self, Box<dyn std::error::Error>> {
        let mut renderer = PixmanRenderer::new()
            .map_err(|e| format!("Failed to create Pixman renderer: {:?}", e))?;

        let size = Size::from((width as i32, height as i32));
        let buffer: Image<'static, 'static> = renderer
            .create_buffer(DrmFourcc::Xrgb8888, size)
            .map_err(|e| format!("Failed to create offscreen buffer: {:?}", e))?;

        let output = Output::new(
            "ivnc-headless".to_string(),
            PhysicalProperties {
                size: (0, 0).into(),
                subpixel: Subpixel::Unknown,
                make: "iVnc".into(),
                model: "Virtual".into(),
                serial_number: "0".into(),
            },
        );

        let mode = Mode {
            size: (width as i32, height as i32).into(),
            refresh: 60_000,
        };
        output.change_current_state(
            Some(mode),
            None,
            Some(smithay::output::Scale::Fractional(scale)),
            Some((0, 0).into()),
        );
        output.set_preferred(mode);

        let damage_tracker = OutputDamageTracker::from_output(&output);

        info!(
            "Headless backend created: {}x{} @ 60Hz, scale {scale} (Pixman)",
            width, height
        );

        Ok(Self {
            renderer,
            buffer,
            output,
            damage_tracker,
            width,
            height,
        })
    }

    pub fn output(&self) -> &Output {
        &self.output
    }

    /// Send frame callbacks to all mapped windows so clients keep submitting.
    pub fn send_frame_callbacks(&self, state: &super::Compositor) {
        state.space.elements().for_each(|window| {
            window.send_frame(&self.output, state.start_time.elapsed(), None, |_, _| {
                Some(self.output.clone())
            });
        });
        if let smithay::input::pointer::CursorImageStatus::Surface(surface) = &state.cursor_status {
            smithay::desktop::utils::send_frames_surface_tree(
                surface,
                &self.output,
                state.start_time.elapsed(),
                None,
                |_, _| Some(self.output.clone()),
            );
        }
    }

    /// Lets one window, possibly minimized or covered, submit its next frame.
    pub fn send_window_frame(&self, window: &Window, state: &super::Compositor) {
        window.send_frame(&self.output, state.start_time.elapsed(), None, |_, _| {
            Some(self.output.clone())
        });
    }

    /// Renders a single window, scaled to fit the bounds, into new XRGB pixels.
    pub fn render_window(
        &mut self,
        window: &Window,
        max_w: u32,
        max_h: u32,
    ) -> Option<(u32, u32, Vec<u8>)> {
        let geometry = window.geometry();
        let output_scale = self.output.current_scale().fractional_scale();
        let pixels = geometry.size.to_physical_precise_round(output_scale);
        let (width, height, reduction) =
            crate::web::window_preview::fit(pixels.w, pixels.h, max_w, max_h)?;
        let size: Size<i32, Physical> = (width as i32, height as i32).into();
        let scale = Scale::from(output_scale * reduction);
        let offset = geometry.loc.to_f64().to_physical(scale);
        let location: Point<i32, Physical> =
            Point::<f64, Physical>::from((-offset.x, -offset.y)).to_i32_round();
        let elements: Vec<WaylandSurfaceRenderElement<PixmanRenderer>> =
            window.render_elements(&mut self.renderer, location, scale, 1.0);
        let pixels = self.render_offscreen(size, scale, &elements)?;
        Some((width, height, pixels))
    }

    /// Renders the desktop at `sharp::FACTOR` times its density, into new XRGB
    /// pixels. Also returns the size of the desktop itself.
    pub fn render_sharp(&mut self, state: &super::Compositor) -> Option<(Vec<u8>, u32, u32)> {
        let factor = super::sharp::FACTOR;
        let size = Size::from(((self.width * factor) as i32, (self.height * factor) as i32));
        let scale = state.output_scale() * f64::from(factor);
        let elements = window_elements(&mut self.renderer, &self.output, state, scale)?;
        let pixels = self.render_offscreen(size, scale.into(), &elements)?;
        Some((pixels, self.width, self.height))
    }

    fn render_offscreen<E: RenderElement<PixmanRenderer>>(
        &mut self,
        size: Size<i32, Physical>,
        scale: Scale<f64>,
        elements: &[E],
    ) -> Option<Vec<u8>> {
        let buffer_size = Size::from((size.w, size.h));
        let mut buffer: Image<'static, 'static> = self
            .renderer
            .create_buffer(DrmFourcc::Xrgb8888, buffer_size)
            .map_err(|e| warn!("Failed to create offscreen buffer: {:?}", e))
            .ok()?;
        let mut framebuffer = self
            .renderer
            .bind(&mut buffer)
            .map_err(|e| warn!("Failed to bind offscreen buffer: {:?}", e))
            .ok()?;
        let mut tracker = OutputDamageTracker::new(size, scale, Transform::Normal);
        if let Err(e) = tracker.render_output(
            &mut self.renderer,
            &mut framebuffer,
            0,
            elements,
            [0.1, 0.1, 0.1, 1.0],
        ) {
            warn!("Offscreen render failed: {:?}", e);
            return None;
        }
        let region = Rectangle::new((0, 0).into(), buffer_size);
        let mapping = self
            .renderer
            .copy_framebuffer(&framebuffer, region, DrmFourcc::Xrgb8888)
            .map_err(|e| warn!("Failed to copy offscreen buffer: {:?}", e))
            .ok()?;
        let pixels = self.renderer.map_texture(&mapping).ok()?.to_vec();
        (pixels.len() == (size.w * size.h * 4) as usize).then_some(pixels)
    }

    /// Render the compositor space and return raw pixel data.
    /// Caller is responsible for only calling this when there is work to do.
    pub fn render_frame(&mut self, state: &mut super::Compositor) -> Option<Vec<u8>> {
        let mut framebuffer = match self.renderer.bind(&mut self.buffer) {
            Ok(fb) => fb,
            Err(e) => {
                warn!("Failed to bind framebuffer: {:?}", e);
                return None;
            }
        };

        // age=0: always full render. Skipping logic is handled by the
        // caller via Compositor::needs_redraw so we don't rely on the
        // damage tracker's broken skip path.
        let render_result = if state.device_fit
            && state
                .space
                .elements()
                .any(|w| state.window_view(w).is_some())
        {
            let output_scale = state.output_scale();
            let elements = window_elements(&mut self.renderer, &self.output, state, output_scale)?;
            self.damage_tracker.render_output(
                &mut self.renderer,
                &mut framebuffer,
                0,
                &elements,
                [0.1, 0.1, 0.1, 1.0],
            )
        } else {
            render_output::<_, WaylandSurfaceRenderElement<PixmanRenderer>, _, _>(
                &self.output,
                &mut self.renderer,
                &mut framebuffer,
                1.0,
                0,
                [&state.space],
                &[],
                &mut self.damage_tracker,
                [0.1, 0.1, 0.1, 1.0],
            )
        };

        match render_result {
            Ok(_result) => {
                let size = Size::from((self.width as i32, self.height as i32));
                let region = Rectangle::new((0, 0).into(), size);

                let mapping =
                    match self
                        .renderer
                        .copy_framebuffer(&framebuffer, region, DrmFourcc::Xrgb8888)
                    {
                        Ok(m) => m,
                        Err(e) => {
                            warn!("Failed to copy framebuffer: {:?}", e);
                            return None;
                        }
                    };

                match self.renderer.map_texture(&mapping) {
                    Ok(data) => Some(data.to_vec()),
                    Err(e) => {
                        warn!("Failed to map texture: {:?}", e);
                        None
                    }
                }
            }
            Err(e) => {
                warn!("Render output failed: {:?}", e);
                None
            }
        }
    }

    /// Allocate before committing any output or persistent state.
    pub fn prepare_resize(&mut self, width: u32, height: u32) -> Result<PreparedResize, String> {
        let buffer = self
            .renderer
            .create_buffer(DrmFourcc::Xrgb8888, (width as i32, height as i32).into())
            .map_err(|e| format!("Failed to create buffer: {e:?}"))?;
        Ok(PreparedResize {
            buffer,
            width,
            height,
        })
    }

    /// All fallible work (including persistence) is complete before announcing
    /// a mode or scale to clients. A scale-only change reuses the framebuffer.
    pub fn apply_resize(&mut self, prepared: Option<PreparedResize>, scale: f64) {
        let mode = prepared.map(|prepared| {
            self.buffer = prepared.buffer;
            self.width = prepared.width;
            self.height = prepared.height;
            Mode {
                size: (self.width as i32, self.height as i32).into(),
                refresh: 60_000,
            }
        });
        self.output.change_current_state(
            mode,
            None,
            Some(smithay::output::Scale::Fractional(scale)),
            None,
        );
        if let Some(mode) = mode {
            self.output.set_preferred(mode);
        }
        self.reset_damage();
        info!(
            "Headless backend resized to {}x{}, scale {scale}",
            self.width, self.height
        );
    }

    pub fn reset_damage(&mut self) {
        self.damage_tracker = OutputDamageTracker::from_output(&self.output);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scale_only_keeps_the_physical_mode_and_framebuffer() {
        let mut backend = HeadlessBackend::new(1080, 2000, 1.0).unwrap();
        let buffer = backend.buffer.as_ptr();
        let mut space = smithay::desktop::Space::<Window>::default();
        space.map_output(backend.output(), (0, 0));
        backend.apply_resize(None, 2.75);
        assert_eq!(backend.buffer.as_ptr(), buffer);
        let output = backend.output();
        assert_eq!(output.current_mode().unwrap().size, (1080, 2000).into());
        assert_eq!(output.current_scale().fractional_scale(), 2.75);
        assert_eq!(output.current_scale().integer_scale(), 3);
        assert_eq!(
            space.output_geometry(output).unwrap().size,
            (393, 728).into()
        );

        // Dropping a prepared change (e.g. on save failure) is a rollback.
        drop(backend.prepare_resize(800, 600).unwrap());
        assert_eq!(backend.output().current_scale().fractional_scale(), 2.75);
        assert_eq!(backend.buffer.as_ptr(), buffer);
        let prepared = backend.prepare_resize(1280, 720).unwrap();
        backend.apply_resize(Some(prepared), 2.0);
        assert_eq!(
            space.output_geometry(backend.output()).unwrap().size,
            (640, 360).into()
        );
    }
}
