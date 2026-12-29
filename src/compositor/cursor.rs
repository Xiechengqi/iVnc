//! Convert SHM cursor surfaces to the browser's existing PNG cursor protocol.
use super::Compositor;
use base64::Engine;
use smithay::{
    backend::renderer::utils::RendererSurfaceStateUserData,
    input::pointer::{CursorImageStatus, CursorImageSurfaceData},
    reexports::wayland_server::{protocol::wl_shm::Format, Resource},
    utils::{Logical, Point, Size, Transform},
    wayland::{compositor::with_states, shm::with_buffer_contents},
};

const MAX_CURSOR_SIZE: i32 = 128;

struct CursorGeometry {
    width: usize,
    height: usize,
    hotx: i32,
    hoty: i32,
    scale: Option<f64>,
}

impl CursorGeometry {
    // Use the surface destination even when wp_viewporter or an integer
    // buffer scale makes the SHM buffer larger than the logical cursor.
    fn new(size: Size<i32, Logical>, hotspot: Point<i32, Logical>, output: f64) -> Option<Self> {
        let longest = size.w.max(size.h);
        if size.w <= 0 || size.h <= 0 || longest > MAX_CURSOR_SIZE {
            return None;
        }
        // Use the same density for both axes and the hotspot. Only send an
        // override when the display density would exceed the bitmap limit.
        let scale = output.min(f64::from(MAX_CURSOR_SIZE) / f64::from(longest));
        let pixel = |v: i32| (f64::from(v) * scale).round() as i32;
        let (width, height) = (pixel(size.w), pixel(size.h));
        Some(Self {
            width: width as usize,
            height: height as usize,
            hotx: pixel(hotspot.x).clamp(0, width - 1),
            hoty: pixel(hotspot.y).clamp(0, height - 1),
            scale: (scale < output).then_some(scale),
        })
    }

    fn message(&self, png: &[u8]) -> String {
        let mut data = serde_json::json!({
            "handle": 1, "curdata": base64::engine::general_purpose::STANDARD.encode(png),
            "hotx": self.hotx, "hoty": self.hoty
        });
        if let Some(scale) = self.scale {
            data["scale"] = scale.into();
        }
        format!("cursor,{data}")
    }
}

impl Compositor {
    pub fn cursor_message(&self) -> String {
        let override_message =
            |name: &str| format!("cursor,{}", serde_json::json!({"override": name}));
        let surface = match &self.cursor_status {
            CursorImageStatus::Hidden => return override_message("none"),
            CursorImageStatus::Named(icon) => return override_message(icon.name()),
            CursorImageStatus::Surface(s) if s.is_alive() => s,
            _ => return override_message("default"),
        };
        let message = with_states(surface, |states| {
            let hotspot = states
                .data_map
                .get::<CursorImageSurfaceData>()?
                .lock()
                .ok()?
                .hotspot;
            let data = states
                .data_map
                .get::<RendererSurfaceStateUserData>()?
                .lock()
                .ok()?;
            // Cursor transforms/viewport crops are uncommon. Do not read their
            // buffers with an incorrect geometry; use the default in that case.
            if data.buffer_transform() != Transform::Normal {
                return None;
            }
            let buffer_size = data.buffer_size()?;
            let view = data.view()?;
            if view.src.loc != (0.0, 0.0).into() || view.src.size != buffer_size.to_f64() {
                return None;
            }
            let buffer = data.buffer()?;
            let geometry = CursorGeometry::new(view.dst, hotspot, self.output_scale())?;
            let (width, height) = (geometry.width, geometry.height);
            let image = with_buffer_contents(buffer, |ptr, len, meta| {
                if meta.width <= 0
                    || meta.height <= 0
                    || meta.offset < 0
                    || meta.stride < meta.width.checked_mul(4)?
                {
                    return None;
                }
                if !matches!(meta.format, Format::Argb8888 | Format::Xrgb8888) {
                    return None;
                }
                let end = (meta.offset as usize)
                    .checked_add((meta.stride as usize).checked_mul(meta.height as usize)?)?;
                if end > len {
                    return None;
                }
                let mut rgba = Vec::with_capacity(width * height * 4);
                // Read only inside Smithay's guarded SHM mapping callback.
                for y in 0..height {
                    for x in 0..width {
                        let src_x = x * meta.width as usize / width;
                        let src_y = y * meta.height as usize / height;
                        let offset =
                            meta.offset as usize + src_y * meta.stride as usize + src_x * 4;
                        let pixel = u32::from_ne_bytes(unsafe {
                            std::ptr::read_volatile(ptr.add(offset).cast::<[u8; 4]>())
                        });
                        let a = if meta.format == Format::Xrgb8888 {
                            255
                        } else {
                            (pixel >> 24) as u8
                        };
                        // Wayland ARGB is premultiplied; PNG uses straight alpha.
                        let unpremultiply = |v: u8| {
                            if a == 0 {
                                0
                            } else {
                                ((v as u32 * 255 + a as u32 / 2) / a as u32).min(255) as u8
                            }
                        };
                        rgba.extend_from_slice(&[
                            unpremultiply((pixel >> 16) as u8),
                            unpremultiply((pixel >> 8) as u8),
                            unpremultiply(pixel as u8),
                            a,
                        ]);
                    }
                }
                let mut png = Vec::new();
                let mut encoder = png::Encoder::new(&mut png, width as u32, height as u32);
                encoder.set_color(png::ColorType::Rgba);
                encoder.set_depth(png::BitDepth::Eight);
                encoder.write_header().ok()?.write_image_data(&rgba).ok()?;
                Some(png)
            })
            .ok()??;
            Some(geometry.message(&image))
        });
        message.unwrap_or_else(|| override_message("default"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn physical_cursor_size_and_hotspot_follow_surface_not_buffer() {
        for (scale, width, hotx) in [(1., 24, 7), (1.5, 36, 11), (2.75, 66, 19)] {
            let g = CursorGeometry::new((24, 24).into(), (7, -1).into(), scale).unwrap();
            assert_eq!((g.width, g.hotx, g.hoty), (width, hotx, 0));
            assert!(!g.message(&[]).contains("\"scale\""));
        }
        let g = CursorGeometry::new((24, 24).into(), (24, 24).into(), 2.).unwrap();
        assert_eq!((g.hotx, g.hoty), (47, 47));
        for size in [(0, 24), (24, 0), (129, 1)] {
            assert!(CursorGeometry::new(size.into(), (0, 0).into(), 1.).is_none());
        }
    }

    #[test]
    fn capped_bitmap_reports_its_density_and_preserves_logical_size() {
        let g = CursorGeometry::new((48, 24).into(), (9, 6).into(), 2.75).unwrap();
        assert_eq!((g.width, g.height), (128, 64));
        let message = g.message(&[1, 2, 3]);
        let data: serde_json::Value =
            serde_json::from_str(message.strip_prefix("cursor,").unwrap()).unwrap();
        assert_eq!(
            data,
            serde_json::json!({
                "handle": 1, "curdata": "AQID", "hotx": 24, "hoty": 16, "scale": 128.0 / 48.0
            })
        );
        let g = CursorGeometry::new((32, 64).into(), (4, 5).into(), 3.).unwrap();
        assert_eq!((g.width, g.height, g.hotx, g.hoty), (64, 128, 8, 10));
        assert_eq!(g.scale, Some(2.));
        let g = CursorGeometry::new((128, 128).into(), (0, 0).into(), 2.).unwrap();
        assert_eq!(g.scale, Some(1.));
    }
}
