//! XDG Shell handler for toplevel windows and popups

use smithay::{
    delegate_xdg_shell,
    desktop::{
        find_popup_root_surface, get_popup_toplevel_coords, PopupKeyboardGrab, PopupKind,
        PopupManager, PopupPointerGrab, PopupUngrabStrategy, Space, Window,
    },
    input::{
        pointer::{Focus, GrabStartData as PointerGrabStartData},
        Seat,
    },
    reexports::{
        wayland_protocols::xdg::shell::server::{xdg_positioner, xdg_toplevel},
        wayland_server::{
            protocol::{wl_output::WlOutput, wl_seat, wl_surface::WlSurface},
            Resource,
        },
    },
    utils::{Logical, Point, Rectangle, Serial},
    wayland::{
        compositor::with_states,
        shell::xdg::{
            PopupSurface, PositionerState, ToplevelSurface, XdgShellHandler, XdgShellState,
            XdgToplevelSurfaceData,
        },
    },
};

use crate::compositor::{
    grabs::{MoveSurfaceGrab, ResizeSurfaceGrab},
    Compositor,
};

impl XdgShellHandler for Compositor {
    fn xdg_shell_state(&mut self) -> &mut XdgShellState {
        &mut self.xdg_shell_state
    }

    fn new_toplevel(&mut self, surface: ToplevelSurface) {
        self.window_keys
            .insert(surface.wl_surface().id(), uuid::Uuid::new_v4());
        let is_dialog = surface.parent().is_some();
        let window = Window::new_wayland_window(surface.clone());
        self.space.map_element(window, (0, 0), false);
        if let Some(geometry) = self
            .space
            .outputs()
            .next()
            .and_then(|o| self.space.output_geometry(o))
        {
            surface.with_pending_state(|state| {
                if self.output_scale() != 1.0 {
                    state.bounds = Some(geometry.size);
                }
                if !is_dialog {
                    // Fill the desktop without telling Electron it entered fullscreen.
                    state.states.set(xdg_toplevel::State::Maximized);
                    state.size = Some(geometry.size);
                }
            });
        }
        if is_dialog {
            self.dialog_surfaces.insert(surface.wl_surface().id());
        } else {
            self.window_registry.push(surface.wl_surface().clone());
        }
        // Initial configure is sent on the first commit, after set_parent,
        // min/max size and decoration requests have been processed.
        self.taskbar_dirty = true;
        self.activate_window(surface.wl_surface());
    }

    fn parent_changed(&mut self, surface: ToplevelSurface) {
        if surface.parent().is_some() {
            let proto_id = surface.wl_surface().id();
            log::info!("parent_changed: dialog detected (sid={:?})", proto_id);
            self.dialog_surfaces.insert(proto_id.clone());
            self.placed_dialogs.remove(&proto_id);

            // Remove from taskbar if it was previously registered as a main window
            let surf_id = surface.wl_surface().id();
            let was_registered = self.window_registry.iter().any(|w| w.id() == surf_id);
            if was_registered {
                self.window_registry.retain(|w| w.id() != surf_id);
                self.taskbar_dirty = true;
                log::info!("parent_changed: removed sid={:?} from taskbar", proto_id);
            }

            // Undo fullscreen: let the app use its preferred dialog size
            let decoration_mode = self.decoration_mode_for(&surface);
            surface.with_pending_state(|state| {
                state.states.unset(xdg_toplevel::State::Fullscreen);
                state.states.unset(xdg_toplevel::State::Maximized);
                state.size = None;
                state.decoration_mode = Some(decoration_mode);
            });
            if surface.is_initial_configure_sent() {
                surface.send_pending_configure();
            }
        } else if self.dialog_surfaces.remove(&surface.wl_surface().id()) {
            self.placed_dialogs.remove(&surface.wl_surface().id());
            if !self.window_registry.contains(surface.wl_surface()) {
                self.window_registry.push(surface.wl_surface().clone());
            }
            self.configure_toplevel_decoration(&surface);
            self.taskbar_dirty = true;
        }
    }

    fn new_popup(&mut self, surface: PopupSurface, _positioner: PositionerState) {
        self.unconstrain_popup(&surface);
        let _ = self.popups.track_popup(PopupKind::Xdg(surface));
    }

    fn reposition_request(
        &mut self,
        surface: PopupSurface,
        positioner: PositionerState,
        token: u32,
    ) {
        let shown_y = surface.with_cached_state(|state| {
            state
                .last_acked
                .as_ref()
                .map(|configure| configure.state.geometry.loc.y)
        });
        surface.with_pending_state(|state| {
            let geometry = positioner.get_geometry();
            state.geometry = geometry;
            state.positioner = positioner;
        });
        self.unconstrain_popup_impl(&surface, shown_y);
        surface.send_repositioned(token);
    }

    fn move_request(&mut self, surface: ToplevelSurface, seat: wl_seat::WlSeat, serial: Serial) {
        if surface.with_pending_state(|s| {
            s.states.contains(xdg_toplevel::State::Maximized)
                || s.states.contains(xdg_toplevel::State::Fullscreen)
        }) {
            return;
        }
        let seat = Seat::from_resource(&seat).unwrap();
        let wl_surface = surface.wl_surface();

        if let Some(start_data) = check_grab(&seat, wl_surface, serial) {
            let pointer = seat.get_pointer().unwrap();
            let Some(window) = self
                .space
                .elements()
                .find(|w| w.toplevel().unwrap().wl_surface() == wl_surface)
                .cloned()
            else {
                return;
            };
            if self.window_view(&window).is_some() {
                return;
            }
            let initial_window_location = self.space.element_location(&window).unwrap();

            let grab = MoveSurfaceGrab {
                start_data,
                window,
                initial_window_location,
            };
            pointer.set_grab(self, grab, serial, Focus::Clear);
        }
    }

    fn resize_request(
        &mut self,
        surface: ToplevelSurface,
        seat: wl_seat::WlSeat,
        serial: Serial,
        edges: xdg_toplevel::ResizeEdge,
    ) {
        if surface.with_pending_state(|s| {
            s.states.contains(xdg_toplevel::State::Maximized)
                || s.states.contains(xdg_toplevel::State::Fullscreen)
        }) {
            return;
        }
        let seat = Seat::from_resource(&seat).unwrap();
        let wl_surface = surface.wl_surface();

        if let Some(start_data) = check_grab(&seat, wl_surface, serial) {
            let pointer = seat.get_pointer().unwrap();
            let Some(window) = self
                .space
                .elements()
                .find(|w| w.toplevel().unwrap().wl_surface() == wl_surface)
                .cloned()
            else {
                return;
            };
            if self.window_view(&window).is_some() {
                return;
            }
            let initial_window_location = self.space.element_location(&window).unwrap();
            let initial_window_size = window.geometry().size;

            surface.with_pending_state(|state| {
                state.states.set(xdg_toplevel::State::Resizing);
            });
            if surface.is_initial_configure_sent() {
                surface.send_pending_configure();
            }

            let grab = ResizeSurfaceGrab::start(
                start_data,
                window,
                edges.into(),
                Rectangle::new(initial_window_location, initial_window_size),
            );
            pointer.set_grab(self, grab, serial, Focus::Clear);
        }
    }

    fn maximize_request(&mut self, surface: ToplevelSurface) {
        if self.dialog_surfaces.contains(&surface.wl_surface().id()) {
            return;
        }
        self.save_normal_geometry(surface.wl_surface());
        let output_geometry = self
            .space
            .outputs()
            .next()
            .and_then(|o| self.space.output_geometry(o));
        if let Some(geometry) = output_geometry {
            surface.with_pending_state(|state| {
                state.states.set(xdg_toplevel::State::Maximized);
                state.size = Some(geometry.size);
            });
            if surface.is_initial_configure_sent() {
                surface.send_pending_configure();
            }
            if let Some(window) = self.window_for_surface(surface.wl_surface()) {
                if self.space.element_location(&window).is_some() {
                    self.space.map_element(window, geometry.loc, false);
                }
            }
        }
    }

    fn unmaximize_request(&mut self, surface: ToplevelSurface) {
        self.restore_window_geometry(surface.wl_surface(), false);
    }

    fn fullscreen_request(&mut self, surface: ToplevelSurface, _output: Option<WlOutput>) {
        self.save_normal_geometry(surface.wl_surface());
        let output_geometry = self
            .space
            .outputs()
            .next()
            .and_then(|o| self.space.output_geometry(o));
        if let Some(geometry) = output_geometry {
            surface.with_pending_state(|state| {
                state.states.set(xdg_toplevel::State::Fullscreen);
                state.size = Some(geometry.size);
            });
            if surface.is_initial_configure_sent() {
                surface.send_pending_configure();
            }
            if let Some(window) = self.window_for_surface(surface.wl_surface()) {
                if self.space.element_location(&window).is_some() {
                    self.space.map_element(window, geometry.loc, false);
                }
            }
        }
    }

    fn unfullscreen_request(&mut self, surface: ToplevelSurface) {
        self.restore_window_geometry(surface.wl_surface(), true);
    }

    fn minimize_request(&mut self, surface: ToplevelSurface) {
        self.minimize_window(surface.wl_surface());
    }

    fn toplevel_destroyed(&mut self, surface: ToplevelSurface) {
        let id = surface.wl_surface().id();
        // Keyboard focus may still point at a popup or subsurface of this window.
        if self
            .clipboard_paste
            .focus()
            .is_some_and(|focus| self.toplevel_surface(focus).id() == id)
        {
            self.clipboard_paste
                .interrupt("focus_changed", std::time::Instant::now());
        }
        // Direct xdg parents are stored as wl_surface references by Smithay.
        // Destroying a toplevel does not clear those references automatically.
        // Per xdg-shell, surviving children inherit the destroyed parent's
        // parent; an orphaned child must regain its own toolbar entry.
        let children: Vec<_> = self
            .space
            .elements()
            .chain(self.minimized_windows.values().map(|(w, _)| w))
            .filter_map(|w| {
                w.toplevel()
                    .filter(|t| t.parent().as_ref() == Some(surface.wl_surface()))
                    .cloned()
            })
            .collect();
        for child in children {
            with_states(child.wl_surface(), |states| {
                states
                    .data_map
                    .get::<XdgToplevelSurfaceData>()
                    .unwrap()
                    .lock()
                    .unwrap()
                    .parent = surface.parent();
            });
            self.parent_changed(child);
        }
        self.dialog_surfaces.remove(&id);
        self.placed_dialogs.remove(&id);
        if let Some(window) = self.window_for_surface(surface.wl_surface()) {
            self.space.unmap_elem(&window);
        }
        self.minimized_windows.remove(&id);
        self.minimized_window_order.retain(|item| item != &id);
        self.normal_geometry.remove(&id);
        self.window_registry.retain(|wl| wl.id() != id);
        self.window_keys.remove(&id);
        self.window_content_seq.remove(&id);
        let focused = self.seat.get_keyboard().and_then(|kb| kb.current_focus());
        if focused.as_ref() == Some(surface.wl_surface()) {
            let next = self.space.elements().rev().find_map(|w| {
                let surface = w.toplevel()?.wl_surface();
                (surface.id() != id && surface.is_alive()).then(|| surface.clone())
            });
            let keyboard = self.seat.get_keyboard().unwrap();
            keyboard.set_focus(self, next, smithay::utils::SERIAL_COUNTER.next_serial());
        }
        self.taskbar_dirty = true;
        self.needs_redraw = true;
    }

    fn grab(&mut self, surface: PopupSurface, seat: wl_seat::WlSeat, serial: Serial) {
        let seat: Seat<Compositor> = Seat::from_resource(&seat).unwrap();
        let kind = PopupKind::Xdg(surface);

        // Find the root toplevel surface for this popup chain
        let root = find_popup_root_surface(&kind).ok().and_then(|root| {
            self.space
                .elements()
                .find(|w| w.toplevel().unwrap().wl_surface() == &root)
                .map(|w| w.toplevel().unwrap().wl_surface().clone())
        });

        let Some(root) = root else { return };

        let ret = self.popups.grab_popup(root, kind, &seat, serial);

        if let Ok(mut grab) = ret {
            if let Some(keyboard) = seat.get_keyboard() {
                if keyboard.is_grabbed()
                    && !(keyboard.has_grab(serial)
                        || keyboard.has_grab(grab.previous_serial().unwrap_or(serial)))
                {
                    grab.ungrab(PopupUngrabStrategy::All);
                    return;
                }
                keyboard.set_focus(self, grab.current_grab(), serial);
                keyboard.set_grab(self, PopupKeyboardGrab::new(&grab), serial);
            }
            if let Some(pointer) = seat.get_pointer() {
                if pointer.is_grabbed()
                    && !(pointer.has_grab(serial)
                        || pointer
                            .has_grab(grab.previous_serial().unwrap_or_else(|| grab.serial())))
                {
                    grab.ungrab(PopupUngrabStrategy::All);
                    return;
                }
                pointer.set_grab(self, PopupPointerGrab::new(&grab), serial, Focus::Keep);
            }
            self.popup_grab = Some(grab);
        }
    }
}

delegate_xdg_shell!(Compositor);

fn check_grab(
    seat: &Seat<Compositor>,
    surface: &WlSurface,
    serial: Serial,
) -> Option<PointerGrabStartData<Compositor>> {
    let pointer = seat.get_pointer()?;
    if !pointer.has_grab(serial) {
        return None;
    }
    let start_data = pointer.grab_start_data()?;
    let (focus, _) = start_data.focus.as_ref()?;
    if !focus.id().same_client_as(&surface.id()) {
        return None;
    }
    Some(start_data)
}

/// Should be called on `WlSurface::commit`
pub fn handle_commit(
    popups: &mut PopupManager,
    space: &Space<Window>,
    surface: &WlSurface,
    taskbar_dirty: &mut bool,
) {
    if let Some(window) = space
        .elements()
        .find(|w| w.toplevel().unwrap().wl_surface() == surface)
        .cloned()
    {
        let (initial_configure_sent, identity_available) = with_states(surface, |states| {
            let data = states
                .data_map
                .get::<XdgToplevelSurfaceData>()
                .unwrap()
                .lock()
                .unwrap();
            (
                data.initial_configure_sent,
                data.title.is_some() || data.app_id.is_some(),
            )
        });
        if !initial_configure_sent {
            // Fixed-size Electron windows (including late set_parent requests)
            // cannot obey a desktop-sized configure. Read committed limits.
            let fixed = with_states(surface, |states| {
                let mut cache = states
                    .cached_state
                    .get::<smithay::wayland::shell::xdg::SurfaceCachedState>();
                let limits = cache.current();
                limits.min_size.w > 0 && limits.min_size.h > 0 && limits.min_size == limits.max_size
            });
            if fixed {
                window.toplevel().unwrap().with_pending_state(|state| {
                    if !state.states.contains(xdg_toplevel::State::Fullscreen) {
                        state.states.unset(xdg_toplevel::State::Maximized);
                        state.size = None;
                    }
                });
            }
            window.toplevel().unwrap().send_configure();
        }
        // Mark dirty on every commit that has title/app_id — the main loop
        // will deduplicate by comparing the serialized JSON.
        if identity_available {
            *taskbar_dirty = true;
        }
    }

    popups.commit(surface);
    if let Some(popup) = popups.find_popup(surface) {
        match popup {
            PopupKind::Xdg(ref xdg) => {
                if !xdg.is_initial_configure_sent() {
                    xdg.send_configure().expect("initial configure failed");
                }
            }
            PopupKind::InputMethod(ref _input_method) => {}
        }
    }
}

impl Compositor {
    /// Complete a popup grab whose popup was destroyed by the client before
    /// queued input is injected. Smithay's grab restores the pointer's old
    /// location when it ends lazily; sending one stationary motion now makes
    /// the restore use the current location and focus instead.
    pub fn finish_popup_grab(&mut self) {
        if !self
            .popup_grab
            .as_ref()
            .is_some_and(|grab| grab.has_ended())
        {
            return;
        }
        self.popup_grab = None;
        let Some(pointer) = self.seat.get_pointer() else {
            return;
        };
        let is_popup_grab = pointer
            .with_grab(|_, grab| {
                grab.downcast_ref::<PopupPointerGrab<Compositor>>()
                    .is_some()
            })
            .unwrap_or(false);
        if !is_popup_grab {
            return;
        }
        let location = pointer.current_location();
        // The grab's root window decides the view while it is active. Once it
        // ends, the same output pixel may belong to another view. Smithay's
        // unset path cannot accept a rebased location in this motion, so avoid
        // entering a wrong surface here and let the rebase below correct the
        // stationary pointer immediately afterwards.
        let output = self.pointer_output(location);
        let unchanged_view = self.pointer_view == self.ungrabbed_view_under(output);
        let focus = if unchanged_view {
            self.surface_under(location)
        } else {
            None
        };
        pointer.motion(
            self,
            focus,
            &smithay::input::pointer::MotionEvent {
                location,
                serial: smithay::utils::SERIAL_COUNTER.next_serial(),
                time: self.start_time.elapsed().as_millis() as u32,
            },
        );
        pointer.frame(self);
        if self.device_fit {
            self.rebase_pointer_at_output(output);
        }
    }

    pub(crate) fn unconstrain_popup(&self, popup: &PopupSurface) {
        self.unconstrain_popup_impl(popup, None);
    }

    fn unconstrain_popup_impl(&self, popup: &PopupSurface, shown_y: Option<i32>) {
        let Ok(root) = find_popup_root_surface(&PopupKind::Xdg(popup.clone())) else {
            return;
        };
        let Some(window) = self
            .space
            .elements()
            .find(|w| w.toplevel().unwrap().wl_surface() == &root)
        else {
            return;
        };

        let output = self.space.outputs().next().unwrap();
        let output_geo = self.space.output_geometry(output).unwrap();
        let window_geo = self.space.element_geometry(window).unwrap();
        let popup_coords = get_popup_toplevel_coords(&PopupKind::Xdg(popup.clone()));

        let mut target = self.popup_target(window).unwrap_or(output_geo);
        target.loc -= popup_coords;
        target.loc -= window_geo.loc;
        let pointer = self.pointer_in_popup_target(window, window_geo, popup_coords);

        popup.with_pending_state(|state| {
            let positioner = state.positioner;
            let geometry = positioner.get_unconstrained_geometry(target);
            state.geometry =
                barely_visible_popup_geometry(geometry, &positioner, target, pointer, shown_y);
        });
    }

    // Pointer locations are scene coordinates of the view underneath them.
    // Convert through the output pixel so a scaled window compares the pointer
    // with its popup in the same coordinate space as `target`.
    fn pointer_in_popup_target(
        &self,
        window: &Window,
        window_geo: Rectangle<i32, Logical>,
        popup_coords: Point<i32, Logical>,
    ) -> Option<Point<f64, Logical>> {
        let pointer = self.seat.get_pointer()?;
        let output = self.pointer_output(pointer.current_location());
        let scene = self.window_view(window).map_or(output, |view| {
            window_geo.loc.to_f64() + (output - view.drawn.loc).downscale(view.scale)
        });
        Some(scene - window_geo.loc.to_f64() - popup_coords.to_f64())
    }
}

fn visible_axis_length(start: i32, length: i32, target_start: i32, target_length: i32) -> i32 {
    ((start + length).min(target_start + target_length) - start.max(target_start)).max(0)
}

fn shift_inside_axis(start: i32, length: i32, target_start: i32, target_length: i32) -> i32 {
    if start < target_start {
        target_start - start
    } else {
        (start + length - (target_start + target_length)).max(0)
    }
}

fn slide_inside_axis(start: i32, length: i32, target_start: i32, target_length: i32) -> i32 {
    if start < target_start {
        target_start
    } else if start + length > target_start + target_length {
        target_start + target_length - length
    } else {
        start
    }
}

fn clamp_inside_axis(start: i32, length: i32, target_start: i32, target_length: i32) -> i32 {
    if length >= target_length {
        target_start
    } else {
        slide_inside_axis(start, length, target_start, target_length)
    }
}

// These inversions are the x/y halves of smithay's private flip implementation.
// They mirror the popup at the centre of the anchor rectangle while keeping the
// positioner's offset unchanged.
fn invert_anchor_x(anchor: xdg_positioner::Anchor) -> xdg_positioner::Anchor {
    use xdg_positioner::Anchor;
    match anchor {
        Anchor::Left => Anchor::Right,
        Anchor::Right => Anchor::Left,
        Anchor::TopLeft => Anchor::TopRight,
        Anchor::TopRight => Anchor::TopLeft,
        Anchor::BottomLeft => Anchor::BottomRight,
        Anchor::BottomRight => Anchor::BottomLeft,
        x => x,
    }
}

fn invert_anchor_y(anchor: xdg_positioner::Anchor) -> xdg_positioner::Anchor {
    use xdg_positioner::Anchor;
    match anchor {
        Anchor::Top => Anchor::Bottom,
        Anchor::Bottom => Anchor::Top,
        Anchor::TopLeft => Anchor::BottomLeft,
        Anchor::TopRight => Anchor::BottomRight,
        Anchor::BottomLeft => Anchor::TopLeft,
        Anchor::BottomRight => Anchor::TopRight,
        x => x,
    }
}

fn invert_gravity_x(gravity: xdg_positioner::Gravity) -> xdg_positioner::Gravity {
    use xdg_positioner::Gravity;
    match gravity {
        Gravity::Left => Gravity::Right,
        Gravity::Right => Gravity::Left,
        Gravity::TopLeft => Gravity::TopRight,
        Gravity::TopRight => Gravity::TopLeft,
        Gravity::BottomLeft => Gravity::BottomRight,
        Gravity::BottomRight => Gravity::BottomLeft,
        x => x,
    }
}

fn invert_gravity_y(gravity: xdg_positioner::Gravity) -> xdg_positioner::Gravity {
    use xdg_positioner::Gravity;
    match gravity {
        Gravity::Top => Gravity::Bottom,
        Gravity::Bottom => Gravity::Top,
        Gravity::TopLeft => Gravity::BottomLeft,
        Gravity::TopRight => Gravity::BottomRight,
        Gravity::BottomLeft => Gravity::TopLeft,
        Gravity::BottomRight => Gravity::TopRight,
        x => x,
    }
}

fn flipped_x_geometry(mut positioner: PositionerState) -> Rectangle<i32, Logical> {
    positioner.anchor_edges = invert_anchor_x(positioner.anchor_edges);
    positioner.gravity = invert_gravity_x(positioner.gravity);
    positioner.get_geometry()
}

fn flipped_y_geometry(mut positioner: PositionerState) -> Rectangle<i32, Logical> {
    positioner.anchor_edges = invert_anchor_y(positioner.anchor_edges);
    positioner.gravity = invert_gravity_y(positioner.gravity);
    positioner.get_geometry()
}

struct AxisRescue {
    adjusted_start: i32,
    adjusted_length: i32,
    unflipped_start: i32,
    flipped_start: Option<i32>,
    requested: i32,
    target_start: i32,
    target_length: i32,
    resize_allowed: bool,
    vertical: bool,
}

fn rescue_axis(axis: AxisRescue) -> (i32, i32) {
    let visible = visible_axis_length(
        axis.adjusted_start,
        axis.adjusted_length,
        axis.target_start,
        axis.target_length,
    );
    let resized_inside = axis.vertical
        && axis.resize_allowed
        && axis.adjusted_length < axis.requested
        && axis.adjusted_start >= axis.target_start
        && axis.adjusted_start + axis.adjusted_length <= axis.target_start + axis.target_length;
    let divisor = if resized_inside { 4 } else { 2 };
    if axis.requested <= 0 || visible as i64 * divisor >= axis.requested as i64 {
        return (axis.adjusted_start, axis.adjusted_length);
    }
    if axis.requested > axis.target_length {
        // It cannot be fully inside. Resize it to the target if the client
        // permits that; otherwise show as much of the requested size as possible.
        let length = if axis.resize_allowed {
            axis.target_length
        } else {
            axis.requested
        };
        return (axis.target_start, length);
    }

    let mut start = axis.unflipped_start;
    if let Some(flipped_start) = axis.flipped_start {
        let unflipped_shift =
            shift_inside_axis(start, axis.requested, axis.target_start, axis.target_length);
        let flipped_shift = shift_inside_axis(
            flipped_start,
            axis.requested,
            axis.target_start,
            axis.target_length,
        );
        if flipped_shift < unflipped_shift {
            start = flipped_start;
        }
    }
    (
        slide_inside_axis(start, axis.requested, axis.target_start, axis.target_length),
        axis.requested,
    )
}

fn contains_pointer(geometry: Rectangle<i32, Logical>, pointer: Point<f64, Logical>) -> bool {
    pointer.x >= geometry.loc.x as f64
        && pointer.x < (geometry.loc.x + geometry.size.w) as f64
        && pointer.y >= geometry.loc.y as f64
        && pointer.y < (geometry.loc.y + geometry.size.h) as f64
}

fn vertical_clear_of_pointer(
    requested_height: i32,
    target: Rectangle<i32, Logical>,
    pointer: Point<f64, Logical>,
    resize_y: bool,
) -> Option<(i32, i32)> {
    if requested_height <= 0 {
        return None;
    }
    let target_bottom = target.loc.y + target.size.h;
    let below_start = (pointer.y + 24.).ceil() as i32;
    let below_start = below_start.max(target.loc.y);
    let below_height = target_bottom - below_start;
    if below_height >= requested_height {
        return Some((below_start, requested_height));
    }

    let above_bottom = (pointer.y - 24.).floor() as i32;
    let above_bottom = above_bottom.min(target_bottom);
    let above_height = above_bottom - target.loc.y;
    if above_height >= requested_height {
        return Some((above_bottom - requested_height, requested_height));
    }
    if !resize_y {
        return None;
    }

    let (start, height) = if below_height >= above_height {
        (below_start, below_height)
    } else {
        (target.loc.y, above_height)
    };
    (height >= 80 && height as i64 * 4 >= requested_height as i64).then_some((start, height))
}

/// Last-resort placement for a popup that is mostly invisible after the
/// adjustments permitted by the client. xdg-positioner normally forbids any
/// other compositor movement, but a narrow phone output can otherwise place a
/// submenu completely outside the picture or leave only one or two pixels of
/// it. If less than half of the requested width or height is inside the
/// target, compare the unflipped placement with the flipped one when the
/// client allowed that flip, prefer the side needing less movement to fit
/// (the unflipped side on a tie), slide it fully inside, and restore the
/// requested size when it fits. A vertically resized scrolling list that fits
/// inside the target is useful already, so it is kept unless less than a
/// quarter of its requested height remains.
///
/// Chrome opens submenus on pointer press and interprets the release position
/// itself. A rescue must therefore not leave the popup under that pointer:
/// move it 24 px below or above the pointer when the full height fits, shrink
/// it to the larger side when resize_y permits and enough height remains, or
/// abandon the rescue entirely. A repositioned popup that is already shown
/// keeps its old vertical position instead, so it does not run away from the
/// pointer while it is being used.
fn barely_visible_popup_geometry(
    mut geometry: Rectangle<i32, Logical>,
    positioner: &PositionerState,
    target: Rectangle<i32, Logical>,
    pointer: Option<Point<f64, Logical>>,
    shown_y: Option<i32>,
) -> Rectangle<i32, Logical> {
    let client_geometry = geometry;
    let unflipped = positioner.get_geometry();
    let flipped_x = positioner
        .constraint_adjustment
        .contains(xdg_positioner::ConstraintAdjustment::FlipX)
        .then(|| flipped_x_geometry(*positioner).loc.x);
    let flipped_y = positioner
        .constraint_adjustment
        .contains(xdg_positioner::ConstraintAdjustment::FlipY)
        .then(|| flipped_y_geometry(*positioner).loc.y);
    let horizontal = rescue_axis(AxisRescue {
        adjusted_start: client_geometry.loc.x,
        adjusted_length: client_geometry.size.w,
        unflipped_start: unflipped.loc.x,
        flipped_start: flipped_x,
        requested: positioner.rect_size.w,
        target_start: target.loc.x,
        target_length: target.size.w,
        resize_allowed: positioner
            .constraint_adjustment
            .contains(xdg_positioner::ConstraintAdjustment::ResizeX),
        vertical: false,
    });
    let vertical = rescue_axis(AxisRescue {
        adjusted_start: client_geometry.loc.y,
        adjusted_length: client_geometry.size.h,
        unflipped_start: unflipped.loc.y,
        flipped_start: flipped_y,
        requested: positioner.rect_size.h,
        target_start: target.loc.y,
        target_length: target.size.h,
        resize_allowed: positioner
            .constraint_adjustment
            .contains(xdg_positioner::ConstraintAdjustment::ResizeY),
        vertical: true,
    });
    let rescued = horizontal != (client_geometry.loc.x, client_geometry.size.w)
        || vertical != (client_geometry.loc.y, client_geometry.size.h);
    (geometry.loc.x, geometry.size.w) = horizontal;
    (geometry.loc.y, geometry.size.h) = vertical;

    if rescued {
        if let Some(shown_y) = shown_y {
            geometry.loc.y =
                clamp_inside_axis(shown_y, geometry.size.h, target.loc.y, target.size.h);
        } else if let Some(pointer) = pointer.filter(|pointer| contains_pointer(geometry, *pointer))
        {
            let resize_y = positioner
                .constraint_adjustment
                .contains(xdg_positioner::ConstraintAdjustment::ResizeY);
            let Some((y, height)) =
                vertical_clear_of_pointer(positioner.rect_size.h, target, pointer, resize_y)
            else {
                return client_geometry;
            };
            geometry.loc.y = y;
            geometry.size.h = height;
        }
    }
    geometry
}

#[cfg(test)]
mod tests {
    use super::*;
    use xdg_positioner::{Anchor, ConstraintAdjustment, Gravity};

    fn rect(x: i32, y: i32, w: i32, h: i32) -> Rectangle<i32, Logical> {
        Rectangle::new((x, y).into(), (w, h).into())
    }

    fn positioner(
        anchor_rect: Rectangle<i32, Logical>,
        requested: (i32, i32),
        anchor: Anchor,
        gravity: Gravity,
        adjustment: ConstraintAdjustment,
    ) -> PositionerState {
        PositionerState {
            rect_size: requested.into(),
            anchor_rect,
            anchor_edges: anchor,
            gravity,
            constraint_adjustment: adjustment,
            ..Default::default()
        }
    }

    // A zero-sized bottom-right anchor puts the unflipped popup exactly at x/y.
    fn edge_positioner(
        x: i32,
        y: i32,
        requested: (i32, i32),
        adjustment: ConstraintAdjustment,
    ) -> PositionerState {
        positioner(
            rect(x, y, 0, 0),
            requested,
            Anchor::BottomRight,
            Gravity::BottomRight,
            adjustment,
        )
    }

    fn rescued(
        positioner: PositionerState,
        geometry: Rectangle<i32, Logical>,
        target: Rectangle<i32, Logical>,
    ) -> Rectangle<i32, Logical> {
        barely_visible_popup_geometry(geometry, &positioner, target, None, None)
    }

    fn rescued_unflipped(
        x: i32,
        y: i32,
        geometry: Rectangle<i32, Logical>,
        requested: (i32, i32),
        target: Rectangle<i32, Logical>,
    ) -> Rectangle<i32, Logical> {
        rescued(
            edge_positioner(x, y, requested, ConstraintAdjustment::empty()),
            geometry,
            target,
        )
    }

    fn rescued_at_pointer(
        positioner: PositionerState,
        geometry: Rectangle<i32, Logical>,
        target: Rectangle<i32, Logical>,
        pointer: (f64, f64),
    ) -> Rectangle<i32, Logical> {
        barely_visible_popup_geometry(geometry, &positioner, target, Some(pointer.into()), None)
    }

    #[test]
    fn mostly_offscreen_submenu_slides_inside_without_resize() {
        let target = rect(0, 0, 401, 800);
        let requested = (368, 276);
        assert_eq!(
            rescued_unflipped(401, 100, rect(401, 100, 368, 276), requested, target),
            rect(33, 100, 368, 276)
        );
        // The same popup after resize_x left only two visible pixels.
        assert_eq!(
            rescued_unflipped(399, 100, rect(399, 100, 2, 276), requested, target),
            rect(33, 100, 368, 276)
        );
        assert_eq!(
            rescued_unflipped(-366, 100, rect(0, 100, 2, 276), requested, target),
            rect(0, 100, 368, 276)
        );
    }

    fn chrome_adjustment() -> ConstraintAdjustment {
        ConstraintAdjustment::SlideY
            | ConstraintAdjustment::FlipX
            | ConstraintAdjustment::ResizeX
            | ConstraintAdjustment::ResizeY
    }

    fn chrome_submenu_positioner(
        menu_width: i32,
        adjustment: ConstraintAdjustment,
    ) -> PositionerState {
        positioner(
            rect(0, 0, menu_width, 20),
            (368, 276),
            Anchor::Right,
            Gravity::BottomRight,
            adjustment,
        )
    }

    #[test]
    fn last_resort_compares_the_flipped_side_and_prefers_unflipped_on_a_tie() {
        for (desktop, menu_x, menu_width, expected_output_x) in
            [(818, 359, 459, 0), (600, 141, 459, 0), (401, 0, 401, 33)]
        {
            let positioner = chrome_submenu_positioner(menu_width, chrome_adjustment());
            let target = rect(-menu_x, 0, desktop, 800);
            let geometry = positioner.get_unconstrained_geometry(target);
            let result = rescued(positioner, geometry, target);
            assert_eq!(result.size, (368, 276).into());
            assert_eq!(result.loc.y, 10);
            assert_eq!(result.loc.x + menu_x, expected_output_x);
        }
    }

    #[test]
    fn last_resort_does_not_flip_without_the_client_permission() {
        let menu_x = 359;
        let adjustment = ConstraintAdjustment::SlideY
            | ConstraintAdjustment::ResizeX
            | ConstraintAdjustment::ResizeY;
        let positioner = chrome_submenu_positioner(459, adjustment);
        let target = rect(-menu_x, 0, 818, 800);
        let geometry = positioner.get_unconstrained_geometry(target);
        let result = rescued(positioner, geometry, target);
        // Without flip_x only the unflipped right side is available: output x = 450.
        assert_eq!(result, rect(91, 10, 368, 276));
        assert_eq!(result.loc.x + menu_x, 450);
    }

    #[test]
    fn last_resort_applies_the_same_flip_comparison_vertically() {
        let positioner = positioner(
            rect(100, 350, 20, 20),
            (100, 380),
            Anchor::Bottom,
            Gravity::Bottom,
            ConstraintAdjustment::FlipY,
        );
        let target = rect(0, 0, 400, 500);
        let geometry = positioner.get_unconstrained_geometry(target);
        assert_eq!(geometry.loc.y, 370);
        assert_eq!(rescued(positioner, geometry, target), rect(60, 0, 100, 380));
    }

    #[test]
    fn flipped_geometry_keeps_the_positioner_offset_unmirrored() {
        let mut positioner = positioner(
            rect(10, 20, 30, 40),
            (12, 8),
            Anchor::BottomRight,
            Gravity::BottomRight,
            ConstraintAdjustment::FlipX | ConstraintAdjustment::FlipY,
        );
        positioner.offset = (5, 7).into();
        assert_eq!(flipped_x_geometry(positioner).loc, (3, 67).into());
        assert_eq!(flipped_y_geometry(positioner).loc, (45, 19).into());
    }

    #[test]
    fn visible_enough_or_client_adjusted_popups_are_unchanged() {
        let target = rect(0, 0, 400, 800);
        for geometry in [
            rect(340, 100, 100, 50), // 60% visible
            rect(350, 100, 100, 50), // exactly half visible
            rect(40, 100, 100, 50),  // already inside after flip or slide
        ] {
            assert_eq!(
                rescued_unflipped(geometry.loc.x, geometry.loc.y, geometry, (100, 50), target),
                geometry
            );
        }
    }

    #[test]
    fn rescue_applies_vertically_and_at_a_nonzero_target_origin() {
        assert_eq!(
            rescued_unflipped(
                100,
                510,
                rect(100, 510, 100, 200),
                (100, 200),
                rect(0, 0, 400, 500)
            ),
            rect(100, 300, 100, 200)
        );
        assert_eq!(
            rescued_unflipped(
                451,
                100,
                rect(451, 100, 368, 276),
                (368, 276),
                rect(50, 60, 401, 500)
            ),
            rect(83, 100, 368, 276)
        );
    }

    #[test]
    fn popup_larger_than_target_starts_at_the_target_edge() {
        assert_eq!(
            rescued_unflipped(
                500,
                100,
                rect(500, 100, 400, 100),
                (400, 100),
                rect(100, 0, 300, 800)
            ),
            rect(100, 100, 400, 100)
        );
        assert_eq!(
            rescued_unflipped(
                100,
                900,
                rect(100, 900, 100, 500),
                (100, 500),
                rect(0, 200, 400, 300)
            ),
            rect(100, 200, 100, 500)
        );
    }

    #[test]
    fn resizable_popup_larger_than_target_gets_the_target_length() {
        let target = rect(100, 0, 400, 800);
        assert_eq!(
            rescued(
                edge_positioner(498, 100, (500, 100), ConstraintAdjustment::ResizeX),
                rect(498, 100, 2, 100),
                target
            ),
            rect(100, 100, 400, 100)
        );
        assert_eq!(
            rescued(
                edge_positioner(498, 100, (500, 100), ConstraintAdjustment::empty()),
                rect(498, 100, 500, 100),
                target
            ),
            rect(100, 100, 500, 100)
        );

        let target = rect(0, 100, 800, 400);
        assert_eq!(
            rescued(
                edge_positioner(100, 498, (100, 500), ConstraintAdjustment::ResizeY),
                rect(100, 498, 100, 2),
                target
            ),
            rect(100, 100, 100, 400)
        );
    }

    #[test]
    fn vertically_resized_scrolling_list_uses_the_quarter_limit_on_both_sides() {
        let target = rect(0, 0, 400, 500);
        let below = edge_positioner(100, 450, (100, 400), ConstraintAdjustment::ResizeY);
        for geometry in [rect(100, 310, 100, 190), rect(100, 400, 100, 100)] {
            assert_eq!(rescued(below, geometry, target), geometry);
        }
        assert_eq!(
            rescued(below, rect(100, 401, 100, 99), target),
            rect(100, 100, 100, 400)
        );

        let above = edge_positioner(100, -350, (100, 400), ConstraintAdjustment::ResizeY);
        for geometry in [rect(100, 0, 100, 190), rect(100, 0, 100, 100)] {
            assert_eq!(rescued(above, geometry, target), geometry);
        }
        assert_eq!(
            rescued(above, rect(100, 0, 100, 99), target),
            rect(100, 0, 100, 400)
        );
    }

    #[test]
    fn horizontally_resized_popup_keeps_the_half_rule() {
        let target = rect(0, 0, 400, 500);
        let positioner = edge_positioner(450, 100, (400, 100), ConstraintAdjustment::ResizeX);
        for geometry in [rect(210, 100, 190, 100), rect(300, 100, 100, 100)] {
            assert_eq!(
                rescued(positioner, geometry, target),
                rect(0, 100, 400, 100)
            );
        }
    }

    fn pointer_positioner(y: i32, adjustment: ConstraintAdjustment) -> PositionerState {
        edge_positioner(401, y, (368, 276), adjustment)
    }

    #[test]
    fn horizontal_rescue_moves_below_or_above_the_pointer() {
        let resize_y = ConstraintAdjustment::ResizeY;
        let target = rect(0, 0, 401, 600);
        let positioner = pointer_positioner(259, resize_y);
        assert_eq!(
            rescued_at_pointer(positioner, rect(401, 259, 368, 276), target, (84., 286.)),
            rect(33, 310, 368, 276)
        );

        let target = rect(0, 0, 401, 500);
        let positioner = pointer_positioner(260, resize_y);
        assert_eq!(
            rescued_at_pointer(positioner, rect(401, 260, 368, 276), target, (100., 450.)),
            rect(33, 150, 368, 276)
        );
    }

    #[test]
    fn horizontal_rescue_shrinks_or_is_abandoned_when_it_cannot_clear_the_pointer() {
        let target = rect(0, 0, 401, 300);
        let geometry = rect(401, 100, 368, 276);
        let positioner = pointer_positioner(100, ConstraintAdjustment::ResizeY);
        assert_eq!(
            rescued_at_pointer(positioner, geometry, target, (100., 140.)),
            rect(33, 164, 368, 136)
        );
        assert_eq!(
            rescued_at_pointer(
                pointer_positioner(100, ConstraintAdjustment::empty()),
                geometry,
                target,
                (100., 140.)
            ),
            geometry
        );

        let target = rect(0, 0, 401, 200);
        let geometry = rect(401, 50, 368, 276);
        assert_eq!(
            rescued_at_pointer(positioner, geometry, target, (100., 100.)),
            geometry
        );
    }

    #[test]
    fn vertical_rescue_moves_below_or_above_the_pointer() {
        let target = rect(0, 0, 400, 500);
        let above = edge_positioner(100, 510, (100, 200), ConstraintAdjustment::empty());
        let geometry = above.get_unconstrained_geometry(target);
        assert_eq!(
            rescued_at_pointer(above, geometry, target, (150., 350.)),
            rect(100, 126, 100, 200)
        );

        let below = edge_positioner(100, -300, (100, 200), ConstraintAdjustment::empty());
        let geometry = below.get_unconstrained_geometry(target);
        assert_eq!(
            rescued_at_pointer(below, geometry, target, (150., 150.)),
            rect(100, 174, 100, 200)
        );
    }

    #[test]
    fn vertical_rescue_without_room_or_resize_keeps_the_client_geometry() {
        let target = rect(0, 0, 400, 500);
        let positioner = edge_positioner(100, 350, (100, 400), ConstraintAdjustment::empty());
        let geometry = positioner.get_unconstrained_geometry(target);
        assert_eq!(geometry, rect(100, 350, 100, 400));
        assert_eq!(
            rescued_at_pointer(positioner, geometry, target, (150., 250.)),
            geometry
        );
    }

    #[test]
    fn pointer_outside_a_horizontal_rescue_leaves_the_vertical_position_alone() {
        let target = rect(0, 0, 401, 600);
        let positioner = pointer_positioner(259, ConstraintAdjustment::ResizeY);
        assert_eq!(
            rescued_at_pointer(positioner, rect(401, 259, 368, 276), target, (10., 286.)),
            rect(33, 259, 368, 276)
        );
    }

    #[test]
    fn chrome_submenu_opens_beside_the_press_pointer() {
        let positioner = positioner(
            rect(0, 259, 401, 1),
            (368, 276),
            Anchor::TopRight,
            Gravity::BottomRight,
            chrome_adjustment(),
        );
        // Chrome's full-width menu starts at output y = 80 on a 401 x 822
        // desktop, so the target is shifted into menu-relative coordinates.
        let target = rect(0, -80, 401, 822);
        let geometry = positioner.get_unconstrained_geometry(target);
        assert_eq!(geometry, rect(401, 259, 368, 276));
        assert_eq!(
            rescued_at_pointer(positioner, geometry, target, (84., 286.)),
            rect(33, 310, 368, 276)
        );
        assert_eq!(
            rescued_at_pointer(positioner, geometry, target, (84., 520.)),
            rect(33, 220, 368, 276)
        );
    }
}
