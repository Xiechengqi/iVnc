//! One picture of the desktop at twice its density, for a picture kept by the
//! agent. The window is told a higher preferred scale for a moment. It keeps
//! its size and everyone else keeps seeing the normal picture.
use super::{observer::NormalizedRect, Compositor, HeadlessBackend};
use smithay::{
    backend::renderer::utils::with_renderer_surface_state,
    desktop::PopupManager,
    reexports::wayland_server::{protocol::wl_surface::WlSurface, Resource},
    utils::{Logical, Point},
    wayland::compositor::{with_surface_tree_downward, TraversalAction},
};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::oneshot;

pub const FACTOR: u32 = 2;
const MAX_SCALE: f64 = 3.0;
const MAX_PIXELS: f64 = 16_000_000.0;
/// A client that has not answered by now most likely never will.
const GIVE_UP: Duration = Duration::from_millis(400);
/// Images for the higher density may follow a little after the text.
const QUIET: Duration = Duration::from_millis(150);
const READY: Duration = Duration::from_millis(600);
/// The normal picture is back by now, or is not worth waiting for.
const END: Duration = Duration::from_secs(1);
const CACHE: Duration = Duration::from_secs(2);

pub struct SharpPicture {
    /// XRGB pixels, `FACTOR` times the desktop on each side.
    pub pixels: Vec<u8>,
    /// Size of the desktop itself.
    pub width: u32,
    pub height: u32,
}

pub struct SharpRequest {
    /// The frame the model saw. Pictures kept from the same one share a raise.
    pub frame: u64,
    pub region: NormalizedRect,
    pub reply: oneshot::Sender<Arc<SharpPicture>>,
}

struct Raise {
    window: WlSurface,
    request: Option<SharpRequest>,
    since: Instant,
    content: u64,
    quiet_since: Instant,
    sharp: bool,
}

struct Cached {
    frame: u64,
    window: WlSurface,
    at: Instant,
    picture: Arc<SharpPicture>,
}

#[derive(Default)]
pub struct Sharp {
    raise: Option<Raise>,
    cached: Option<Cached>,
}

/// Buffer pixels per logical pixel of the window's main content. Background
/// surfaces of a single pixel and small decorations say nothing about it.
fn density(window: &WlSurface) -> Option<f64> {
    let mut surfaces = Vec::new();
    with_surface_tree_downward(
        window,
        (),
        |_, _, _| TraversalAction::DoChildren(()),
        |surface, _, _| surfaces.push(surface.clone()),
        |_, _, _| true,
    );
    let sizes: Vec<_> = surfaces
        .iter()
        .filter_map(|surface| {
            with_renderer_surface_state(surface, |state| {
                let size = state.buffer_size()?;
                let view = state.view()?.dst;
                let pixels = f64::from(size.w) * f64::from(state.buffer_scale());
                (view.w > 0 && view.h > 0).then(|| {
                    (
                        i64::from(view.w) * i64::from(view.h),
                        pixels / f64::from(view.w),
                    )
                })
            })
            .flatten()
        })
        .collect();
    let largest = sizes.iter().map(|(area, _)| *area).max()?;
    sizes
        .into_iter()
        .filter(|(area, _)| area * 4 >= largest)
        .map(|(_, density)| density)
        .max_by(f64::total_cmp)
}

impl Compositor {
    /// Until the normal picture is back, nothing on the screen is news to the
    /// agent and its next input has to wait.
    pub fn sharp_active(&self) -> bool {
        self.sharp.raise.is_some()
    }

    /// Dropping the request means no sharp picture.
    pub fn start_sharp(&mut self, request: SharpRequest, now: Instant) {
        let Some(window) = self.sharp_window(request.region) else {
            return;
        };
        if let Some(cached) = self
            .sharp
            .cached
            .as_ref()
            .filter(|c| c.frame == request.frame && c.window == window)
        {
            let _ = request.reply.send(cached.picture.clone());
            return;
        }
        if self.sharp.raise.is_some() || !self.can_sharpen(&window) {
            return;
        }
        let scale = self.output_scale() * f64::from(FACTOR);
        for surface in self.fractional_surfaces.values() {
            if self.toplevel_surface(surface) == window {
                super::extensions::prefer_scale(surface, scale);
            }
        }
        self.sharp.raise = Some(Raise {
            content: self.sharp_content(&window),
            window,
            request: Some(request),
            since: now,
            quiet_since: now,
            sharp: false,
        });
    }

    /// Ends a raise early and forgets the last picture.
    pub fn cancel_sharp(&mut self) {
        self.sharp.cached = None;
        if let Some(raise) = &mut self.sharp.raise {
            raise.request = None;
            self.refresh_fractional_scale();
        }
    }

    /// True when a raise is over and the normal picture is back.
    pub fn poll_sharp(&mut self, backend: &mut HeadlessBackend, now: Instant) -> bool {
        self.sharp.cached.take_if(|c| now >= c.at + CACHE);
        let Some(mut raise) = self.sharp.raise.take() else {
            return false;
        };
        let density = raise
            .window
            .is_alive()
            .then(|| density(&raise.window))
            .flatten();
        let base = self.output_scale();
        let content = self.sharp_content(&raise.window);
        if content != raise.content {
            raise.content = content;
            raise.quiet_since = now;
        }
        raise.sharp |= density.is_some_and(|d| d >= base * f64::from(FACTOR) * 0.95);
        let age = now.saturating_duration_since(raise.since);
        if let Some(request) = raise.request.take() {
            let ready = raise.sharp && (now >= raise.quiet_since + QUIET || age >= READY);
            if ready {
                if let Some((pixels, width, height)) = backend.render_sharp(self) {
                    let picture = Arc::new(SharpPicture {
                        pixels,
                        width,
                        height,
                    });
                    self.sharp.cached = Some(Cached {
                        frame: request.frame,
                        window: raise.window.clone(),
                        at: now,
                        picture: picture.clone(),
                    });
                    let _ = request.reply.send(picture);
                }
            } else if density.is_some()
                && !request.reply.is_closed()
                && (raise.sharp || age < GIVE_UP)
            {
                raise.request = Some(request);
                self.sharp.raise = Some(raise);
                return false;
            }
            // Every surface, so that none can keep the higher scale.
            self.refresh_fractional_scale();
            self.sharp.raise = Some(raise);
            return false;
        }
        let normal = match density {
            // A client may still answer the first scale after we gave up.
            Some(d) => raise.sharp && d <= base * 1.05,
            None => true,
        };
        if normal || age >= END {
            self.needs_redraw = true;
        } else {
            self.sharp.raise = Some(raise);
        }
        self.sharp.raise.is_none()
    }

    fn sharp_content(&self, window: &WlSurface) -> u64 {
        self.window_content_seq
            .get(&window.id())
            .copied()
            .unwrap_or_default()
    }

    fn sharp_window(&self, region: NormalizedRect) -> Option<WlSurface> {
        let output = self.space.outputs().next()?;
        let size = output
            .current_mode()?
            .size
            .to_f64()
            .to_logical(self.output_scale());
        let middle = |a, b| (f64::from(a) + f64::from(b)) / 2000.0;
        let at = Point::<f64, Logical>::from((
            size.w * middle(region.x1, region.x2),
            size.h * middle(region.y1, region.y2),
        ));
        let (window, _) = self.window_at_output(at)?;
        Some(window.toplevel()?.wl_surface().clone())
    }

    fn can_sharpen(&self, window: &WlSurface) -> bool {
        let scale = self.output_scale();
        let sharp = scale * f64::from(FACTOR);
        let fits = |w: f64, h: f64| w * h * f64::from(FACTOR * FACTOR) <= MAX_PIXELS;
        let desktop = self.space.outputs().next().and_then(|o| o.current_mode());
        let size = self
            .window_for_surface(window)
            .map(|w| w.geometry().size.to_f64().to_physical(scale));
        // A page can close its menus when the density changes.
        let menu = self.space.elements().any(|w| {
            w.toplevel().is_some_and(|t| {
                PopupManager::popups_for_surface(t.wl_surface())
                    .next()
                    .is_some()
            })
        });
        scale < f64::from(FACTOR)
            && sharp <= MAX_SCALE
            && desktop.is_some_and(|m| fits(f64::from(m.size.w), f64::from(m.size.h)))
            && size.is_some_and(|s| fits(s.w, s.h))
            && !menu
            && !self.seat.get_pointer().is_some_and(|p| p.is_grabbed())
            && !self.seat.get_keyboard().is_some_and(|k| k.is_grabbed())
            && self
                .fractional_surfaces
                .values()
                .any(|s| self.toplevel_surface(s) == *window)
            && density(window).is_some_and(|d| d < sharp * 0.95)
    }
}
