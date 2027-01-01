//! Window lifetime and geometry are independent of whether a window is mapped.
use super::Compositor;
use smithay::{
    desktop::Window,
    reexports::{
        wayland_protocols::xdg::shell::server::xdg_toplevel::State,
        wayland_server::{protocol::wl_surface::WlSurface, Resource},
    },
    utils::{Logical, Point, Rectangle, Size, SERIAL_COUNTER},
    wayland::{compositor::with_states, shell::xdg::SurfaceCachedState},
};

fn committed_min_size(window: &Window) -> Size<i32, Logical> {
    with_states(window.toplevel().unwrap().wl_surface(), |states| {
        let mut cached = states.cached_state.get::<SurfaceCachedState>();
        cached.current().min_size
    })
}

fn fitted_size_request(
    current: Size<i32, Logical>,
    output: Size<i32, Logical>,
    minimum: Size<i32, Logical>,
) -> Option<Size<i32, Logical>> {
    if current.w <= output.w && current.h <= output.h {
        return None;
    }
    let requested = Size::from((
        minimum.w.max(current.w.min(output.w)),
        minimum.h.max(current.h.min(output.h)),
    ));
    (requested != current).then_some(requested)
}

impl Compositor {
    pub fn toplevel_surface(&self, surface: &WlSurface) -> WlSurface {
        let mut root = surface.clone();
        while let Some(parent) = smithay::wayland::compositor::get_parent(&root) {
            root = parent;
        }
        if let Some(popup) = self.popups.find_popup(&root) {
            if let Ok(parent) = smithay::desktop::find_popup_root_surface(&popup) {
                return parent;
            }
        }
        root
    }

    pub fn window_for_surface(&self, surface: &WlSurface) -> Option<Window> {
        self.space
            .elements()
            .find(|w| w.toplevel().is_some_and(|t| t.wl_surface() == surface))
            .cloned()
            .or_else(|| {
                self.minimized_windows
                    .get(&surface.id())
                    .map(|(window, _)| window.clone())
            })
    }

    /// Explicit xdg parents, never PID relationships, define a window family.
    pub fn root_window_surface(&self, surface: &WlSurface) -> WlSurface {
        let mut root = self.toplevel_surface(surface);
        for _ in 0..32 {
            let parent = self
                .window_for_surface(&root)
                .and_then(|w| w.toplevel().unwrap().parent());
            match parent {
                Some(parent) if parent != root => root = parent,
                _ => break,
            }
        }
        root
    }

    pub fn activate_window(&mut self, surface: &WlSurface) {
        let root = self.root_window_surface(surface);
        let restore: Vec<_> = self
            .minimized_window_order
            .iter()
            .filter(|id| {
                let s = self
                    .minimized_windows
                    .get(*id)
                    .unwrap()
                    .0
                    .toplevel()
                    .unwrap()
                    .wl_surface();
                self.root_window_surface(s) == root
            })
            .cloned()
            .collect();
        for id in restore {
            if let Some((window, location)) = self.minimized_windows.remove(&id) {
                let location = self.reachable_window_location(&window, location);
                self.space.map_element(window, location, false);
            }
        }
        self.minimized_window_order
            .retain(|id| self.minimized_windows.contains_key(id));
        let Some(requested) = self.window_for_surface(surface) else {
            return;
        };
        // Raise every member, parents before children. Stable ordering retains
        // sibling stacking both across activation and a minimize/restore cycle.
        let mut family: Vec<_> = self
            .space
            .elements()
            .filter(|w| self.root_window_surface(w.toplevel().unwrap().wl_surface()) == root)
            .cloned()
            .collect();
        family.sort_by_key(|window| {
            let mut depth = 0;
            let mut surface = window.toplevel().unwrap().wl_surface().clone();
            while depth < 32 {
                let Some(parent) = self
                    .window_for_surface(&surface)
                    .and_then(|w| w.toplevel().unwrap().parent())
                else {
                    break;
                };
                surface = parent;
                depth += 1;
            }
            depth
        });
        let mut window = requested;
        for member in family {
            self.space.raise_element(&member, false);
            let mut current = member.toplevel().unwrap().wl_surface().clone();
            for _ in 0..32 {
                if current == *surface {
                    window = member.clone();
                    break;
                }
                let Some(parent) = self
                    .window_for_surface(&current)
                    .and_then(|w| w.toplevel().unwrap().parent())
                else {
                    break;
                };
                current = parent;
            }
        }
        self.space.raise_element(&window, true);
        let keyboard = self.seat.get_keyboard().unwrap();
        keyboard.set_focus(
            self,
            Some(window.toplevel().unwrap().wl_surface().clone()),
            SERIAL_COUNTER.next_serial(),
        );
        self.taskbar_dirty = true;
        self.needs_redraw = true;
    }

    pub fn minimize_window(&mut self, surface: &WlSurface) {
        let root = self.root_window_surface(surface);
        let family: Vec<_> = self
            .space
            .elements()
            .filter(|w| self.root_window_surface(w.toplevel().unwrap().wl_surface()) == root)
            .cloned()
            .collect();
        for window in family {
            let location = self.space.element_location(&window).unwrap_or_default();
            let id = window.toplevel().unwrap().wl_surface().id();
            self.space.unmap_elem(&window);
            self.minimized_window_order.push(id.clone());
            self.minimized_windows.insert(id, (window, location));
        }
        let keyboard = self.seat.get_keyboard().unwrap();
        if keyboard
            .current_focus()
            .is_some_and(|s| self.root_window_surface(&s) == root)
        {
            let next = self
                .space
                .elements()
                .next_back()
                .map(|w| w.toplevel().unwrap().wl_surface().clone());
            keyboard.set_focus(self, next, SERIAL_COUNTER.next_serial());
        }
        self.taskbar_dirty = true;
        self.needs_redraw = true;
    }

    pub fn save_normal_geometry(&mut self, surface: &WlSurface) {
        if self.normal_geometry.contains_key(&surface.id()) {
            return;
        }
        if let Some(window) = self.window_for_surface(surface) {
            let special = window.toplevel().unwrap().with_pending_state(|s| {
                s.states.contains(State::Maximized) || s.states.contains(State::Fullscreen)
            });
            let size = window.geometry().size;
            if !special && size.w > 0 && size.h > 0 {
                let location = self
                    .space
                    .element_location(&window)
                    .or_else(|| {
                        self.minimized_windows
                            .get(&surface.id())
                            .map(|(_, loc)| *loc)
                    })
                    .unwrap_or_default();
                self.normal_geometry
                    .insert(surface.id(), Rectangle::new(location, size));
            }
        }
    }

    /// Leaving fullscreen restores maximization, if it was present on entry.
    /// A pending unmaximize during fullscreen only clears that saved state.
    pub fn restore_window_geometry(&mut self, surface: &WlSurface, fullscreen: bool) {
        let Some(window) = self.window_for_surface(surface) else {
            return;
        };
        let toplevel = window.toplevel().unwrap();
        let output = self
            .space
            .outputs()
            .next()
            .and_then(|o| self.space.output_geometry(o));
        let saved = self.normal_geometry.get(&surface.id()).copied();
        let special = toplevel.with_pending_state(|state| {
            state.states.unset(if fullscreen {
                State::Fullscreen
            } else {
                State::Maximized
            });
            let special =
                state.states.contains(State::Maximized) || state.states.contains(State::Fullscreen);
            state.size = if special {
                output.map(|g| g.size)
            } else {
                saved.map(|g| output.map_or(g.size, |area| g.size.clamp((1, 1), area.size)))
            };
            special
        });
        toplevel.send_pending_configure();
        if !special {
            self.normal_geometry.remove(&surface.id());
        }
        // A state request must not silently unminimize the application.
        if self.space.element_location(&window).is_some() {
            if let Some(geometry) = if special { output } else { saved } {
                let location = self.reachable_window_location(&window, geometry.loc);
                self.space.map_element(window, location, false);
            }
        }
        self.needs_redraw = true;
    }

    pub(super) fn reachable_window_location(
        &self,
        window: &Window,
        location: Point<i32, Logical>,
    ) -> Point<i32, Logical> {
        let Some(area) = self
            .space
            .outputs()
            .next()
            .and_then(|o| self.space.output_geometry(o))
        else {
            return location;
        };
        let size = window.geometry().size;
        (
            location
                .x
                .clamp(area.loc.x, area.loc.x + (area.size.w - size.w).max(0)),
            location
                .y
                .clamp(area.loc.y, area.loc.y + (area.size.h - size.h).max(0)),
        )
            .into()
    }

    pub(super) fn shrink_dialog(&self, window: &Window) {
        let Some(area) = self
            .space
            .outputs()
            .next()
            .and_then(|o| self.space.output_geometry(o))
        else {
            return;
        };
        let size = window.geometry().size;
        if let Some(request) = fitted_size_request(size, area.size, committed_min_size(window)) {
            let toplevel = window.toplevel().unwrap();
            toplevel.with_pending_state(|state| state.size = Some(request));
            toplevel.send_configure();
        }
    }

    pub fn update_windows(&mut self, fit: bool, layout_changed: bool) {
        let starting = fit && !self.device_fit;
        self.device_fit = fit;
        if layout_changed {
            // This already includes one size request for oversized dialogs.
            self.resize_windows();
        } else if starting {
            for window in self
                .space
                .elements()
                .chain(self.minimized_windows.values().map(|(w, _)| w))
            {
                if self
                    .placed_dialogs
                    .contains(&window.toplevel().unwrap().wl_surface().id())
                {
                    self.shrink_dialog(window);
                }
            }
            self.reposition_windows();
        }
    }

    // Re-map from back to front to preserve stacking. A child placed before
    // the fit began may be outside the output even though it fits by itself.
    fn reposition_windows(&mut self) {
        let windows: Vec<_> = self.space.elements().cloned().collect();
        for window in windows {
            let old = self.space.element_location(&window).unwrap();
            let mut location = self.reachable_window_location(&window, old);
            if self.device_fit
                && location != old
                && self
                    .placed_dialogs
                    .contains(&window.toplevel().unwrap().wl_surface().id())
            {
                location = self.dialog_location(&window).unwrap_or(location);
            }
            self.space.map_element(window, location, false);
        }
    }

    pub fn resize_windows(&mut self) {
        // Space uses the output transform and rounds outward so every physical
        // pixel, including the last column at a fractional scale, is covered.
        let Some(area) = self
            .space
            .outputs()
            .next()
            .and_then(|o| self.space.output_geometry(o))
        else {
            return;
        };
        let size = area.size;
        for window in self
            .space
            .elements()
            .chain(self.minimized_windows.values().map(|(w, _)| w))
        {
            let toplevel = window.toplevel().unwrap();
            let current = window.geometry().size;
            let fitted_request = if self.device_fit {
                fitted_size_request(current, size, committed_min_size(window))
            } else {
                None
            };
            toplevel.with_pending_state(|state| {
                state.bounds = Some(size);
                if state.states.contains(State::Maximized)
                    || state.states.contains(State::Fullscreen)
                {
                    state.size = Some(size);
                } else if current.w > size.w || current.h > size.h {
                    // Floating windows and dialogs may have their own minimum.
                    state.size = if self.device_fit {
                        fitted_request
                    } else {
                        Some(current.clamp((1, 1), size))
                    };
                }
            });
            if toplevel.is_initial_configure_sent() {
                toplevel.send_configure();
            }
            *self
                .window_content_seq
                .entry(toplevel.wl_surface().id())
                .or_default() += 1;
        }
        self.reposition_windows();
        for popup in self.xdg_shell_state.popup_surfaces() {
            self.unconstrain_popup(popup);
            if popup.is_initial_configure_sent() && popup.send_configure().is_err() {
                // xdg-shell forbids moving non-reactive popups. Dismiss these
                // so the client can reopen them against the new work area.
                popup.send_popup_done();
            }
        }
        self.space.refresh();
    }
}
