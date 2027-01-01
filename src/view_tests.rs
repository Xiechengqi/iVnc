// Real xdg-shell clients on the editor fixture's private Wayland socket.
use crate::compositor::state::text_input_tests::{wl_string, Editor, COMPOSITOR, INPUT, SEAT};
use crate::{
    compositor::{agent_seat::AgentInjector, coordinates::PointerPosition, HeadlessBackend},
    inject_button, inject_pointer_motion, InputEventData, MainAgentInjector,
};
use rustix::net::{sendmsg, SendAncillaryBuffer, SendAncillaryMessage, SendFlags};
use smithay::{desktop::Window, reexports::wayland_server::Resource, utils::SERIAL_COUNTER};
use std::{
    io::{IoSlice, Write},
    mem::MaybeUninit,
    os::fd::AsFd,
};

const SHM: u32 = 10;
const WM: u32 = 11;
const RELATIVE_MANAGER: u32 = 12;
const CONSTRAINTS: u32 = 13;
const POINTER: u32 = 14;
const RELATIVE: u32 = 15;
// Each window uses five consecutive IDs for wl_surface, xdg_surface,
// xdg_toplevel (or popup), wl_shm_pool and wl_buffer.
const PAGE: u32 = 16;
const DIALOG: u32 = 21;
const CHILD: u32 = 26;
const POPUP: u32 = 27;
const NESTED: u32 = 33;
const SCREEN: (u32, u32) = (400, 800);
const LARGE: (u32, u32) = (800, 400);

impl Editor {
    fn desktop(fit: bool, scale: f64) -> (Self, HeadlessBackend) {
        let mut e = Self::new();
        let backend =
            HeadlessBackend::new((400. * scale) as u32, (800. * scale) as u32, scale).unwrap();
        e.state.space.map_output(backend.output(), (0, 0));
        e.state.update_windows(fit, false);
        e.request(1, 1, &[9]);
        e.dispatch();
        let globals = e.messages();
        for (name, id) in [
            ("wl_shm", SHM),
            ("xdg_wm_base", WM),
            ("zwp_relative_pointer_manager_v1", RELATIVE_MANAGER),
            ("zwp_pointer_constraints_v1", CONSTRAINTS),
        ] {
            let (_, _, args) = globals
                .iter()
                .find(|(id, _, args)| *id == 9 && wl_string(&args[1..]) == name)
                .unwrap();
            let mut bind = args.clone();
            bind.push(id);
            e.request(9, 0, &bind);
        }
        e.request(SEAT, 0, &[POINTER]);
        e.request(RELATIVE_MANAGER, 1, &[RELATIVE, POINTER]);
        e.dispatch();
        e.messages();
        (e, backend)
    }

    fn paint(&mut self, surface: u32, pool: u32, (w, h): (u32, u32), color: u8) {
        let size = w * h * 4;
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(&vec![color; size as usize]).unwrap();
        let fds = [file.as_fd()];
        let mut space = [MaybeUninit::uninit(); 64];
        let mut control = SendAncillaryBuffer::new(&mut space);
        assert!(control.push(SendAncillaryMessage::ScmRights(&fds)));
        // wl_shm.create_pool, with the file descriptor in ancillary data.
        let bytes: Vec<_> = [SHM, 16 << 16, pool, size]
            .into_iter()
            .flat_map(u32::to_ne_bytes)
            .collect();
        assert_eq!(
            sendmsg(
                &self.peer,
                &[IoSlice::new(&bytes)],
                &mut control,
                SendFlags::empty()
            )
            .unwrap(),
            bytes.len()
        );
        self.request(pool, 0, &[pool + 1, 0, w, h, w * 4, 1]); // XRGB8888
        self.request(surface, 1, &[pool + 1, 0, 0]);
        self.request(surface, 2, &[0, 0, w, h]);
        self.request(surface, 6, &[]);
        self.dispatch();
    }

    fn configures(&mut self, surface: u32) -> Vec<Vec<u32>> {
        let mut configs = Vec::new();
        for (id, opcode, args) in self.messages() {
            if id == surface + 2 && opcode == 0 {
                configs.push(args);
            } else if id == surface + 1 && opcode == 0 {
                self.request(id, 4, &[args[0]]); // xdg_surface.ack_configure
            }
        }
        self.dispatch();
        configs
    }

    fn toplevel(&mut self, id: u32, parent: u32, size: (u32, u32), fixed: bool) -> Window {
        self.toplevel_with_minimum(id, parent, size, None, fixed)
    }

    fn toplevel_min(&mut self, id: u32, parent: u32, size: (u32, u32), min: (u32, u32)) -> Window {
        self.toplevel_with_minimum(id, parent, size, Some(min), false)
    }

    fn toplevel_with_minimum(
        &mut self,
        id: u32,
        parent: u32,
        size: (u32, u32),
        minimum: Option<(u32, u32)>,
        fixed: bool,
    ) -> Window {
        self.request(COMPOSITOR, 0, &[id]);
        self.request(WM, 2, &[id + 1, id]);
        self.request(id + 1, 1, &[id + 2]);
        if parent != 0 {
            self.request(id + 2, 1, &[parent + 2]);
        }
        if let Some(min) = minimum {
            self.request(id + 2, 8, &[min.0, min.1]);
        }
        if fixed {
            self.request(id + 2, 7, &[size.0, size.1]);
            self.request(id + 2, 8, &[size.0, size.1]);
        }
        self.request(id, 6, &[]);
        self.dispatch();
        let initial = self.configures(id);
        assert_eq!(initial.len(), 1);
        if parent != 0 || fixed {
            assert_eq!(initial[0][..2], [0, 0]);
        }
        self.paint(id, id + 3, size, id as u8 * 8);
        let window = self.state.space.elements().next_back().unwrap().clone();
        assert_eq!(
            window.geometry().size,
            (size.0 as i32, size.1 as i32).into()
        );
        window
    }

    fn motion(&mut self, p: &mut PointerPosition, x: i32, y: i32, relative: bool) -> (f64, f64) {
        let size = self
            .state
            .space
            .outputs()
            .next()
            .unwrap()
            .current_mode()
            .unwrap()
            .size;
        inject_pointer_motion(
            &mut self.state,
            &InputEventData {
                mouse_x: x,
                mouse_y: y,
                text: if relative {
                    "relative".into()
                } else {
                    String::new()
                },
                ..Default::default()
            },
            (size.w as u32, size.h as u32),
            p,
            SERIAL_COUNTER.next_serial(),
            1,
        )
    }

    fn button(&mut self, pressed: bool) -> u32 {
        let serial = SERIAL_COUNTER.next_serial();
        inject_button(
            &mut self.state,
            &InputEventData {
                button_pressed: pressed,
                ..Default::default()
            },
            serial,
            2,
        );
        serial.into()
    }

    fn events_for(&mut self, object: u32, opcode: u32) -> Vec<Vec<u32>> {
        self.messages()
            .into_iter()
            .filter_map(|(id, op, args)| (id == object && op == opcode).then_some(args))
            .collect()
    }

    // The private test socket's object ids must be contiguous. A popup uses
    // positioner, wl_surface, xdg_surface, xdg_popup, pool and buffer in that
    // order; `id` is the wl_surface and the positioner is the previous id.
    fn popup(
        &mut self,
        id: u32,
        parent: u32,
        anchor_rect: [u32; 4],
        size: (u32, u32),
        serial: u32,
    ) -> Vec<u32> {
        let positioner = id - 1;
        self.request(WM, 1, &[positioner]);
        self.request(positioner, 1, &[size.0, size.1]);
        self.request(positioner, 2, &anchor_rect);
        self.request(positioner, 3, &[8]); // anchor bottom-right
        self.request(positioner, 4, &[8]); // gravity bottom-right
        self.request(positioner, 5, &[3]); // slide on both axes
        self.request(COMPOSITOR, 0, &[id]);
        self.request(WM, 2, &[id + 1, id]);
        self.request(id + 1, 2, &[id + 2, parent + 1, positioner]);
        self.request(id + 2, 1, &[SEAT, serial]);
        self.request(positioner, 0, &[]);
        self.request(id, 6, &[]);
        self.dispatch();
        let mut configs = self.configures(id);
        assert_eq!(configs.len(), 1);
        configs.remove(0)
    }

    fn destroy_toplevel(&mut self, id: u32) {
        self.request(id + 2, 0, &[]);
        self.request(id + 1, 0, &[]);
        self.request(id, 0, &[]);
        self.dispatch();
    }
}

#[test]
fn only_fitted_dialogs_get_one_shrink_request_including_fixed_sizes() {
    for (fit, fixed) in [(false, false), (true, false), (true, true)] {
        let (mut e, _backend) = Editor::desktop(fit, 1.);
        e.toplevel(PAGE, 0, SCREEN, false);
        let window = e.toplevel(DIALOG, PAGE, LARGE, fixed);
        assert_eq!(
            e.state.space.element_location(&window),
            Some((0, 200).into())
        );
        let configs = e.configures(DIALOG);
        if fit && !fixed {
            assert_eq!(configs.len(), 1);
            assert_eq!(configs[0][..2], [400, 400]);
        } else {
            assert!(configs.is_empty());
        }
        if fit {
            let view = e.state.window_view(&window).unwrap();
            assert_eq!(view.scale, 0.5);
            assert_eq!(view.drawn.loc, (0., 300.).into());
        } else {
            assert!(e.state.window_view(&window).is_none());
        }
        for _ in 0..3 {
            e.request(DIALOG, 6, &[]);
            e.dispatch();
        }
        assert!(e.configures(DIALOG).is_empty());
    }
}

#[test]
fn minimum_size_is_the_floor_and_equal_sizes_need_no_fit_request() {
    let (mut e, _) = Editor::desktop(true, 1.);
    e.toplevel(PAGE, 0, SCREEN, false);
    let dialog = e.toplevel_min(DIALOG, PAGE, LARGE, (600, 300));
    let configs = e.configures(DIALOG);
    assert_eq!(configs.len(), 1);
    assert_eq!(configs[0][..2], [600, 400]);

    e.paint(DIALOG, CHILD, (600, 400), 168);
    assert_eq!(dialog.geometry().size, (600, 400).into());
    let view = e.state.window_view(&dialog).unwrap();
    assert_eq!(view.scale, 400. / 600.);
    assert_eq!(view.drawn.size.w, 400.);
    assert!((view.drawn.size.h - 400. * 400. / 600.).abs() < 1e-9);

    e.state.update_windows(true, true);
    let configs = e.configures(DIALOG);
    assert_eq!(configs.len(), 1);
    assert_eq!(configs[0][..2], [0, 0]);
    assert_eq!(e.state.window_view(&dialog), Some(view));
}

#[test]
fn resize_windows_ignores_minimums_without_a_fit_but_not_fixed_sizes_with_one() {
    for fixed in [false, true] {
        let (mut e, _) = Editor::desktop(false, 1.);
        e.toplevel(PAGE, 0, SCREEN, false);
        let dialog = if fixed {
            e.toplevel(DIALOG, PAGE, LARGE, true)
        } else {
            e.toplevel_min(DIALOG, PAGE, LARGE, (600, 300))
        };

        e.state.update_windows(false, true);
        let configs = e.configures(DIALOG);
        assert_eq!(configs.len(), 1);
        assert_eq!(configs[0][..2], [400, 400]);
        assert!(e.state.window_view(&dialog).is_none());

        e.state.update_windows(true, true);
        let configs = e.configures(DIALOG);
        assert_eq!(configs.len(), 1);
        if fixed {
            assert_eq!(configs[0][..2], [0, 0]);
        } else {
            assert_eq!(configs[0][..2], [600, 400]);
        }
        let view = e.state.window_view(&dialog).unwrap();
        assert_eq!(view.scale, 0.5);
    }
}

#[test]
fn fit_toggle_at_same_size_and_resize_recompute_view_and_pointer() {
    let (mut e, mut backend) = Editor::desktop(false, 1.);
    e.toplevel(PAGE, 0, SCREEN, false);
    let dialog = e.toplevel(DIALOG, PAGE, LARGE, false);
    e.state.update_windows(true, false);
    assert_eq!(e.configures(DIALOG).len(), 1);
    e.state.update_windows(true, false);
    assert!(e.configures(DIALOG).is_empty());
    let mut cursor = PointerPosition::new(400, 800);
    e.motion(&mut cursor, 350, 380, false);
    let pointer = e.state.seat.get_pointer().unwrap();
    assert_eq!(pointer.current_location(), (700., 360.).into());
    e.state.update_windows(false, false);
    e.state.refresh_pointer(Some(cursor.physical()));
    assert_eq!(pointer.current_location(), (350., 380.).into());
    assert!(e.state.window_view(&dialog).is_none());
    assert!(e.configures(DIALOG).is_empty());
    e.state.update_windows(true, false);
    e.state.refresh_pointer(Some(cursor.physical()));
    assert_eq!(pointer.current_location(), (700., 360.).into());
    // Same logical area and view, different physical pixel density.
    let prepared = backend.prepare_resize(500, 1000).unwrap();
    backend.apply_resize(Some(prepared), 1.25);
    e.state.update_windows(true, true);
    e.state.refresh_pointer(Some(cursor.physical()));
    assert_eq!(pointer.current_location(), (560., 208.).into());
    let prepared = backend.prepare_resize(1000, 800).unwrap();
    backend.apply_resize(Some(prepared), 1.);
    e.state.update_windows(true, true);
    e.state.refresh_pointer(Some(cursor.physical()));
    assert_eq!(pointer.current_location(), (350., 380.).into());
    assert!(e.state.window_view(&dialog).is_none());
    // The physical position is authoritative at a different density even
    // when neither the old nor the new position uses a scaled view.
    assert_eq!(e.motion(&mut cursor, 350, 700, false), (350., 700.));
    e.messages();
    let prepared = backend.prepare_resize(500, 1000).unwrap();
    backend.apply_resize(Some(prepared), 1.25);
    e.state.update_windows(true, true);
    e.state.refresh_pointer(Some(cursor.physical()));
    assert_eq!(pointer.current_location(), (280., 560.).into());
    assert_eq!(e.motion(&mut cursor, 2, 4, true), (352., 704.));
}

#[test]
fn oversized_main_and_unparented_fixed_window_keep_registry_and_focus() {
    let (mut e, mut backend) = Editor::desktop(true, 1.);
    let main = e.toplevel(PAGE, 0, LARGE, false);
    assert_eq!(
        e.state.window_view(&main).unwrap().drawn.loc,
        (0., 0.).into()
    );
    let other = e.toplevel(DIALOG, 0, LARGE, true);
    let view = e.state.window_view(&other).unwrap();
    assert_eq!(view.drawn.loc, (0., 300.).into());
    let surface = other.toplevel().unwrap().wl_surface();
    let key = e.state.window_keys[&surface.id()];
    e.state.minimize_window(surface);
    assert!(e.state.window_view(&other).is_none());
    assert_eq!(e.state.window_registry.len(), 2);
    let preview = backend.render_window(&other, 200, 200).unwrap();
    assert_eq!((preview.0, preview.1), (200, 100));
    e.state.activate_window(surface);
    assert_eq!(
        e.state
            .seat
            .get_keyboard()
            .unwrap()
            .current_focus()
            .as_ref(),
        Some(surface)
    );
    assert_eq!(e.state.window_view(&other), Some(view));
    assert_eq!(e.state.window_keys[&surface.id()], key);
}

#[test]
fn growing_dialog_and_stacked_child_use_their_drawn_geometry() {
    let (mut e, _) = Editor::desktop(true, 1.);
    e.toplevel(PAGE, 0, SCREEN, false);
    let dialog = e.toplevel(DIALOG, PAGE, (200, 200), false);
    assert!(e.state.window_view(&dialog).is_none());
    e.paint(DIALOG, CHILD, LARGE, 168);
    assert_eq!(e.state.window_view(&dialog).unwrap().scale, 0.5);
    let child = e.toplevel(CHILD + 2, DIALOG, (600, 600), false);
    let view = e.state.window_view(&child).unwrap();
    assert_eq!(view.drawn.loc, (0., 200.).into());
    let mut cursor = PointerPosition::new(400, 800);
    e.motion(&mut cursor, 200, 400, false);
    let pointer = e.state.seat.get_pointer().unwrap();
    assert_eq!(
        pointer.current_focus().as_ref(),
        Some(child.toplevel().unwrap().wl_surface())
    );
    assert_eq!(
        e.events_for(POINTER, 0)[0][1..],
        [CHILD + 2, 300 * 256, 300 * 256]
    );
    e.state
        .minimize_window(dialog.toplevel().unwrap().wl_surface());
    assert_eq!(e.state.space.elements().count(), 0);
    e.state
        .activate_window(dialog.toplevel().unwrap().wl_surface());
    assert_eq!(e.state.space.elements().next_back(), Some(&child));
    assert_eq!(e.state.window_view(&child), Some(view));
    e.paint(DIALOG, CHILD + 7, (200, 200), 168);
    assert!(e.state.window_view(&dialog).is_none());
}

#[test]
fn small_child_is_centered_on_drawn_parent_and_clamped_inside_output() {
    let (mut e, _) = Editor::desktop(true, 1.);
    e.toplevel(PAGE, 0, LARGE, false); // maximized, drawn at (0, 0), 400 x 200
    let dialog = e.toplevel(DIALOG, PAGE, (200, 80), false);
    assert_eq!(
        e.state.space.element_location(&dialog),
        Some((100, 60).into())
    );
    let child = e.toplevel(CHILD, DIALOG, (350, 700), false);
    assert_eq!(e.state.space.element_location(&child), Some((25, 0).into()));
}

#[test]
fn fit_at_unchanged_size_repositions_an_already_clipped_child() {
    let (mut e, _) = Editor::desktop(false, 1.);
    e.toplevel(PAGE, 0, LARGE, false);
    let dialog = e.toplevel(DIALOG, PAGE, (200, 80), false);
    assert_eq!(
        e.state.space.element_location(&dialog),
        Some((300, 160).into())
    );
    e.state.update_windows(true, false);
    assert_eq!(
        e.state.space.element_location(&dialog),
        Some((100, 60).into())
    );
    assert!(e.configures(DIALOG).is_empty());
    assert_eq!(e.state.space.elements().next_back(), Some(&dialog));
}

#[test]
fn button_relative_motion_drag_outside_and_click_through_the_margin() {
    let (mut e, _) = Editor::desktop(true, 1.5);
    let page = e.toplevel(PAGE, 0, SCREEN, false);
    let dialog = e.toplevel(DIALOG, PAGE, LARGE, false);
    e.configures(DIALOG);
    let mut cursor = PointerPosition::new(600, 1200);
    assert_eq!(e.motion(&mut cursor, 525, 570, false), (525., 570.));
    assert_eq!(
        e.events_for(POINTER, 0)[0][1..],
        [DIALOG, 700 * 256, 160 * 256]
    );
    let serial = e.button(true);
    assert_eq!(e.events_for(POINTER, 3)[0], [serial, 2, 0x110, 1]);
    e.request(DIALOG + 2, 5, &[SEAT, serial]); // move
    e.request(DIALOG + 2, 6, &[SEAT, serial, 10]); // resize bottom-right
    e.dispatch();
    assert_eq!(e.motion(&mut cursor, 15, 30, true), (540., 600.));
    let events = e.messages();
    assert!(
        events.iter().any(|(id, op, args)| *id == RELATIVE
            && *op == 0
            && args[2..] == [20 * 256, 40 * 256, 20 * 256, 40 * 256]),
        "{events:?}"
    );
    assert!(events
        .iter()
        .any(|(id, op, args)| *id == POINTER && *op == 2 && args[1..] == [720 * 256, 200 * 256]));
    // Still delivering to the grabbed surface, beyond its last row.
    e.motion(&mut cursor, 150, 825, false);
    assert_eq!(e.events_for(POINTER, 2)[0][1..], [200 * 256, 500 * 256]);
    assert_eq!(
        e.state.space.element_location(&dialog),
        Some((0, 200).into())
    );
    e.button(false);
    assert_eq!(e.state.pointer_scale(), 1.);
    // This point is inside the original dialog but below its drawn rectangle.
    assert_eq!(
        e.events_for(POINTER, 0)[0][1..],
        [PAGE, 100 * 256, 550 * 256]
    );
    assert_eq!(e.motion(&mut cursor, 3, 0, true), (153., 825.));
    assert_eq!(e.events_for(POINTER, 2)[0][1..], [102 * 256, 550 * 256]);
    e.button(true);
    assert_eq!(
        e.state
            .seat
            .get_keyboard()
            .unwrap()
            .current_focus()
            .as_ref(),
        Some(page.toplevel().unwrap().wl_surface())
    );
    e.button(false);
}

#[test]
fn scaled_lock_and_confinement_restore_physical_position() {
    for opcode in [1, 2] {
        let (mut e, _) = Editor::desktop(true, 2.);
        e.toplevel(PAGE, 0, SCREEN, false);
        e.toplevel(DIALOG, PAGE, LARGE, false);
        let mut cursor = PointerPosition::new(800, 1600);
        e.motion(&mut cursor, 400, 800, false);
        e.request(CONSTRAINTS, opcode, &[CHILD, DIALOG, POINTER, 0, 1]);
        e.dispatch();
        assert_eq!(e.events_for(CHILD, 0).len(), 1);
        assert_eq!(e.motion(&mut cursor, 15, 400, true), (400., 800.));
        assert_eq!(e.events_for(RELATIVE, 0)[0][2..4], [15 * 256, 400 * 256]);
        e.request(CHILD, 0, &[]);
        e.dispatch();
        assert_eq!(e.motion(&mut cursor, 3, 2, true), (403., 802.));
        assert_eq!(e.events_for(POINTER, 2)[0][1..], [403 * 256, 202 * 256]);
    }
}

#[test]
fn caret_and_popup_follow_scaled_parent_even_in_its_margin() {
    let (mut e, mut backend) = Editor::desktop(true, 2.);
    e.toplevel(PAGE, 0, SCREEN, false);
    e.toplevel(DIALOG, PAGE, LARGE, false);
    e.enable(true);
    e.request(INPUT, 6, &[700, 160, 2, 20]);
    e.request(INPUT, 7, &[]);
    e.dispatch();
    let message: serde_json::Value = serde_json::from_str(&e.state.text_input_message()).unwrap();
    assert_eq!(
        message["data"]["cursor"],
        serde_json::json!([700, 760, 2, 20])
    );

    let mut cursor = PointerPosition::new(800, 1600);
    e.motion(&mut cursor, 700, 760, false);
    let serial = e.button(true);
    e.button(false);
    let positioner = CHILD;
    let popup = CHILD + 1;
    e.request(WM, 1, &[positioner]);
    e.request(positioner, 1, &[200, 120]);
    e.request(positioner, 2, &[796, 396, 4, 4]);
    e.request(positioner, 3, &[8]); // anchor bottom-right
    e.request(positioner, 4, &[8]); // gravity bottom-right
    e.request(positioner, 5, &[3]); // slide on both axes
    e.request(COMPOSITOR, 0, &[popup]);
    e.request(WM, 2, &[popup + 1, popup]);
    e.request(popup + 1, 2, &[popup + 2, DIALOG + 1, positioner]);
    e.request(popup + 2, 1, &[SEAT, serial]);
    e.request(popup, 6, &[]);
    e.dispatch();
    let configs = e.configures(popup);
    assert_eq!(configs, [vec![600, 400, 200, 120]]);
    e.paint(popup, popup + 3, (200, 120), 230);
    let pixels = backend.render_frame(&mut e.state).unwrap();
    assert_eq!(pixels[(1050 * 800 + 790) * 4], 230);
    assert_eq!(pixels[(1120 * 800 + 790) * 4], 128);
    e.motion(&mut cursor, 790, 1050, false);
    assert_eq!(
        e.events_for(POINTER, 0)[0][1..],
        [popup, 190 * 256, 50 * 256]
    );
    assert!(e.state.seat.get_pointer().unwrap().is_grabbed());
    e.motion(&mut cursor, 350, 1450, false);
    assert_eq!(e.state.pointer_scale(), 0.5);
}

#[test]
fn frame_without_views_is_identical_and_scaled_dialog_covers_exact_pixels() {
    for scale in [1., 1.5, 2.625, 3.] {
        let (mut e, mut backend) = Editor::desktop(false, scale);
        e.toplevel(PAGE, 0, SCREEN, false);
        let old = backend.render_frame(&mut e.state).unwrap();
        e.state.update_windows(true, false);
        let fitted = backend.render_frame(&mut e.state).unwrap();
        assert!(old == fitted);
        e.toplevel(DIALOG, PAGE, LARGE, false);
        // Use a client buffer dense enough to avoid bilinear upsampling
        // across the outer edge of the XRGB image.
        if scale > 2. {
            e.request(DIALOG, 8, &[2]); // wl_surface.set_buffer_scale
            e.paint(DIALOG, CHILD, (1600, 800), 168);
        }
        let pixels = backend.render_frame(&mut e.state).unwrap();
        let start = (300. * scale).round() as usize;
        let end = start + (200. * scale).round() as usize;
        let stride = (400. * scale) as usize * 4;
        for (y, row) in pixels.chunks_exact(stride).enumerate() {
            if (start..end).contains(&y) {
                assert!(
                    row.chunks_exact(4).all(|p| p[..3] == [168; 3]),
                    "scale {scale}, row {y}: {:?}",
                    &row[..4]
                );
            } else {
                assert!(
                    row == &old[y * stride..(y + 1) * stride],
                    "scale {scale}, row {y}"
                );
            }
        }
    }
}

#[test]
fn stationary_pointer_tracks_a_resized_decorated_dialog_and_its_subsurface() {
    let (mut e, mut backend) = Editor::desktop(true, 1.);
    e.toplevel(PAGE, 0, SCREEN, false);
    let dialog = e.toplevel(DIALOG, PAGE, (200, 200), false);
    let mut cursor = PointerPosition::new(400, 800);
    e.motion(&mut cursor, 180, 350, false);
    e.messages();
    // Grow with client-side decorations inset from the surface origin.
    e.request(DIALOG + 1, 3, &[10, 20, 800, 400]);
    e.paint(DIALOG, CHILD, (820, 440), 168);
    e.state.refresh_pointer(None);
    assert_eq!(e.events_for(POINTER, 2)[0][1..], [370 * 256, 120 * 256]);
    assert_eq!(e.state.window_view(&dialog).unwrap().scale, 0.5);
    // The subsurface starts at (100, 350) in the output.
    e.request(1, 1, &[28]);
    e.dispatch();
    let (_, _, mut bind) = e
        .messages()
        .into_iter()
        .find(|(id, _, args)| *id == 28 && wl_string(&args[1..]) == "wl_subcompositor")
        .unwrap();
    bind.push(29);
    e.request(28, 0, &bind);
    e.request(COMPOSITOR, 0, &[30]);
    e.request(29, 1, &[31, 30, DIALOG]);
    e.request(31, 1, &[210, 120]);
    e.paint(30, 32, (80, 60), 230);
    e.request(DIALOG, 6, &[]);
    e.dispatch();
    let pixels = backend.render_frame(&mut e.state).unwrap();
    assert_eq!(pixels[(350 * 400 + 100) * 4], 230);
    assert_eq!(pixels[(380 * 400 + 100) * 4], 168);
    e.motion(&mut cursor, 120, 365, false);
    assert_eq!(e.events_for(POINTER, 0)[0][1..], [30, 40 * 256, 30 * 256]);
    e.request(DIALOG + 1, 3, &[0, 0, 200, 200]);
    e.paint(DIALOG, 34, (200, 200), 168);
    e.state.refresh_pointer(None);
    assert_eq!(e.state.pointer_scale(), 1.);
    assert_eq!(
        e.events_for(POINTER, 0)[0][1..],
        [DIALOG, 20 * 256, 65 * 256]
    );
}

fn assert_pointer_hit(
    e: &mut Editor,
    cursor: &mut PointerPosition,
    x: i32,
    y: i32,
    surface: u32,
    local: (u32, u32),
) {
    e.motion(cursor, x, y, false);
    let fixed = [local.0 * 256, local.1 * 256];
    let events = e.messages();
    assert!(
        events.iter().any(|(id, op, args)| {
            *id == POINTER
                && ((*op == 0 && args[1] == surface && args[2..] == fixed)
                    || (*op == 2 && args[1..] == fixed))
        }),
        "expected {surface} at {local:?}: {events:?}"
    );
    assert_eq!(
        e.state
            .seat
            .get_pointer()
            .unwrap()
            .current_focus()
            .map(|surface| surface.id().protocol_id()),
        Some(surface)
    );
}

#[test]
fn scaled_dialog_hit_testing_includes_edge_pixels_and_excludes_neighbors() {
    let (mut e, _) = Editor::desktop(true, 1.);
    e.toplevel(PAGE, 0, SCREEN, false);
    let wide = e.toplevel(DIALOG, PAGE, LARGE, false);
    assert_eq!(
        e.state.window_view(&wide).unwrap().drawn.loc,
        (0., 300.).into()
    );
    let mut cursor = PointerPosition::new(400, 800);
    assert_pointer_hit(&mut e, &mut cursor, 0, 300, DIALOG, (0, 0));
    assert_pointer_hit(&mut e, &mut cursor, 399, 499, DIALOG, (798, 398));
    assert_pointer_hit(&mut e, &mut cursor, 200, 299, PAGE, (200, 299));
    assert_pointer_hit(&mut e, &mut cursor, 200, 500, PAGE, (200, 500));
    e.destroy_toplevel(DIALOG);
    e.messages();

    let tall = e.toplevel(CHILD, PAGE, (400, 1600), false);
    assert_eq!(
        e.state.window_view(&tall).unwrap().drawn.loc,
        (100., 0.).into()
    );
    assert_pointer_hit(&mut e, &mut cursor, 100, 0, CHILD, (0, 0));
    assert_pointer_hit(&mut e, &mut cursor, 299, 799, CHILD, (398, 1598));
    assert_pointer_hit(&mut e, &mut cursor, 99, 400, PAGE, (99, 400));
    assert_pointer_hit(&mut e, &mut cursor, 300, 400, PAGE, (300, 400));
}

#[test]
fn two_scaled_dialogs_hit_the_top_one_then_the_one_below() {
    let (mut e, _) = Editor::desktop(true, 1.);
    e.toplevel(PAGE, 0, SCREEN, false);
    e.toplevel(DIALOG, PAGE, LARGE, false);
    e.toplevel(CHILD, PAGE, LARGE, false);
    let mut cursor = PointerPosition::new(400, 800);
    assert_pointer_hit(&mut e, &mut cursor, 200, 400, CHILD, (400, 200));
    e.destroy_toplevel(CHILD);
    e.state.refresh_pointer(None);
    assert_pointer_hit(&mut e, &mut cursor, 200, 400, DIALOG, (400, 200));
}

#[test]
fn closing_a_scaled_dialog_rebases_the_pointer_before_the_next_click() {
    let (mut e, _) = Editor::desktop(true, 1.);
    let page = e.toplevel(PAGE, 0, SCREEN, false);
    e.toplevel(DIALOG, PAGE, LARGE, false);
    let mut cursor = PointerPosition::new(400, 800);
    e.motion(&mut cursor, 200, 400, false);
    assert_eq!(
        e.state.seat.get_pointer().unwrap().current_location(),
        (400., 400.).into()
    );
    e.messages();
    e.destroy_toplevel(DIALOG);
    assert!(e.state.needs_redraw);
    // No pointer motion is needed before the click reaches the page. The
    // press itself rebases the stationary pointer before choosing its target.
    let serial = e.button(true);
    let pointer = e.state.seat.get_pointer().unwrap();
    assert_eq!(pointer.current_location(), (200., 400.).into());
    assert_eq!(
        pointer.current_focus().as_ref(),
        Some(page.toplevel().unwrap().wl_surface())
    );
    let events = e.messages();
    let enter = events
        .iter()
        .find(|(id, op, _)| *id == POINTER && *op == 0)
        .map(|(_, _, args)| args);
    assert_eq!(enter.unwrap()[1..], [PAGE, 200 * 256, 400 * 256]);
    let press = events
        .iter()
        .find(|(id, op, _)| *id == POINTER && *op == 3)
        .map(|(_, _, args)| args);
    assert_eq!(press.unwrap()[..], [serial, 2, 0x110, 1]);
    assert_eq!(
        e.state
            .seat
            .get_keyboard()
            .unwrap()
            .current_focus()
            .as_ref(),
        Some(page.toplevel().unwrap().wl_surface())
    );
    e.button(false);
}

#[test]
fn window_previews_are_byte_identical_when_a_window_gets_a_view() {
    let (mut e, mut backend) = Editor::desktop(false, 1.5);
    e.toplevel(PAGE, 0, SCREEN, false);
    let dialog = e.toplevel(DIALOG, PAGE, LARGE, false);
    let before = backend.render_window(&dialog, 200, 200).unwrap();
    e.state.update_windows(true, false);
    assert!(e.state.window_view(&dialog).is_some());
    let after = backend.render_window(&dialog, 200, 200).unwrap();
    assert_eq!(before, after);
}

#[test]
fn nested_popups_scale_and_hit_inside_a_scaled_dialog() {
    let (mut e, mut backend) = Editor::desktop(true, 1.);
    e.toplevel(PAGE, 0, SCREEN, false);
    e.toplevel(DIALOG, PAGE, LARGE, false);
    let mut cursor = PointerPosition::new(400, 800);
    e.motion(&mut cursor, 200, 400, false);
    let serial = e.button(true);
    e.button(false);
    e.messages();

    // A combo box anchored near the dialog's bottom right remains inside the
    // output-expressed-in-scene-coordinates constraint target.
    let combo = e.popup(POPUP, DIALOG, [680, 340, 20, 20], (100, 80), serial);
    assert_eq!(combo, [700, 360, 100, 80]);
    e.paint(POPUP, POPUP + 3, (100, 80), 230);
    // A menu inside that menu is positioned relative to the popup, but the
    // same scaled transform applies to the whole popup tree.
    let nested = e.popup(NESTED, POPUP, [80, 60, 20, 20], (80, 60), serial);
    assert_eq!(nested, [20, 80, 80, 60]);
    e.paint(NESTED, NESTED + 3, (80, 60), 240);

    let pixels = backend.render_frame(&mut e.state).unwrap();
    assert_eq!(pixels[(490 * 400 + 360) * 4], 230);
    assert_eq!(pixels[(530 * 400 + 370) * 4], 240);
    assert_eq!(pixels[(470 * 400 + 360) * 4], 168);

    assert_pointer_hit(&mut e, &mut cursor, 360, 490, POPUP, (20, 20));
    assert_pointer_hit(&mut e, &mut cursor, 370, 530, NESTED, (20, 20));
}

#[test]
fn agent_click_at_a_rendered_position_hits_the_same_control_as_a_person() {
    let (mut e, mut backend) = Editor::desktop(true, 1.);
    e.toplevel(PAGE, 0, SCREEN, false);
    let dialog = e.toplevel(DIALOG, PAGE, LARGE, false);
    let pixels = backend.render_frame(&mut e.state).unwrap();
    assert_eq!(pixels[(400 * 400 + 200) * 4], 168);

    let mut human_cursor = PointerPosition::new(400, 800);
    e.motion(&mut human_cursor, 200, 400, false);
    let human_enter = e.events_for(POINTER, 0)[0][1..].to_vec();
    assert_eq!(human_enter, [DIALOG, 400 * 256, 200 * 256]);
    // Move outside without clicking: raising the page would legitimately cover
    // the dialog. The re-enter event is the same control hit by the later click.
    e.motion(&mut human_cursor, 200, 600, false);
    e.messages();

    let config = crate::config::Config::default();
    let (input_sender, _input) = tokio::sync::mpsc::unbounded_channel();
    let shared = std::sync::Arc::new(crate::web::SharedState::new(
        config.clone(),
        crate::config::ui::UiConfig::from_env(&config),
        input_sender,
        std::sync::Arc::new(crate::runtime_settings::RuntimeSettings::new(&config)),
        None,
        None,
    ));
    let mut agent_cursor = PointerPosition::new(400, 800);
    {
        let mut injector = MainAgentInjector {
            state: &mut e.state,
            backend: &mut backend,
            shared: &shared,
            source_width: 400,
            source_height: 800,
            prev_cursor_pos: &mut agent_cursor,
        };
        let now = std::time::Instant::now();
        injector.motion(200., 400., now);
        injector.button(0, true, now);
        injector.button(0, false, now);
    }
    assert_eq!(e.events_for(POINTER, 0)[0][1..], human_enter);
    assert_eq!(
        e.state
            .seat
            .get_keyboard()
            .unwrap()
            .current_focus()
            .as_ref(),
        Some(dialog.toplevel().unwrap().wl_surface())
    );
}
