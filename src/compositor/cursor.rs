//! Convert SHM cursor surfaces to the browser's existing PNG cursor protocol.
use super::Compositor;
use base64::Engine;
use smithay::{
    backend::renderer::utils::RendererSurfaceStateUserData,
    input::pointer::{CursorImageStatus, CursorImageSurfaceData},
    reexports::wayland_server::{protocol::wl_shm::Format, Resource},
    utils::Transform,
    wayland::{compositor::with_states, shm::with_buffer_contents},
};

// A cursor's destination and hotspot are surface-local. Its SHM buffer
// may be integer-scaled or mapped to that destination by wp_viewporter.
fn cursor_axis(length: i32, hotspot: i32, scale: f64) -> Option<(usize, i32)> {
    let pixels = (f64::from(length) * scale).round() as i32;
    if !(1..=128).contains(&pixels) {
        return None;
    }
    let hot = (f64::from(hotspot) * scale).round() as i32;
    Some((pixels as usize, hot.clamp(0, pixels - 1)))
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
        let image = with_states(surface, |states| {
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
            let scale = self.output_scale();
            let (width, hotx) = cursor_axis(view.dst.w, hotspot.x, scale)?;
            let (height, hoty) = cursor_axis(view.dst.h, hotspot.y, scale)?;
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
            Some((image, hotx, hoty))
        });
        match image {
            Some((png, hotx, hoty)) => format!(
                "cursor,{}",
                serde_json::json!({
                    "handle": 1, "curdata": base64::engine::general_purpose::STANDARD.encode(png),
                    "hotx": hotx, "hoty": hoty
                })
            ),
            None => override_message("default"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn physical_cursor_size_and_hotspot_follow_surface_not_buffer() {
        assert_eq!(cursor_axis(24, 7, 1.0), Some((24, 7)));
        assert_eq!(cursor_axis(24, 7, 1.5), Some((36, 11)));
        assert_eq!(cursor_axis(24, 7, 2.75), Some((66, 19)));
        assert_eq!(cursor_axis(24, 24, 2.0), Some((48, 47)));
        assert_eq!(cursor_axis(24, -1, 3.0), Some((72, 0)));
        assert_eq!(cursor_axis(0, 0, 1.0), None);
        assert_eq!(cursor_axis(64, 0, 3.0), None);
    }
}
