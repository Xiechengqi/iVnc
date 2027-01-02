//! Compositor state - ported from smithay's smallvil example

use std::{
    collections::{HashMap, HashSet},
    ffi::OsString,
    sync::Arc,
};

use smithay::{
    desktop::{PopupGrab, PopupManager, Space, Window, WindowSurfaceType},
    input::{pointer::PointerHandle, Seat, SeatState},
    reexports::{
        calloop::{generic::Generic, EventLoop, Interest, LoopSignal, Mode, PostAction},
        wayland_server::{
            backend::{ClientData, ClientId, DisconnectReason, ObjectId},
            protocol::wl_surface::WlSurface,
            Display, DisplayHandle,
        },
    },
    utils::{Logical, Point},
    wayland::{
        compositor::{CompositorClientState, CompositorState},
        output::OutputManagerState,
        selection::data_device::DataDeviceState,
        shell::xdg::{decoration::XdgDecorationState, XdgShellState},
        shm::ShmState,
        socket::ListeningSocketSource,
    },
};

#[allow(dead_code)]
pub struct Compositor {
    pub start_time: std::time::Instant,
    pub socket_name: OsString,
    pub display_handle: DisplayHandle,

    pub space: Space<Window>,
    pub device_fit: bool,
    pub(super) pointer_view: Option<(Window, super::view::WindowView)>,
    pub loop_signal: LoopSignal,

    // Smithay protocol state
    pub compositor_state: CompositorState,
    pub xdg_shell_state: XdgShellState,
    pub shm_state: ShmState,
    pub output_manager_state: OutputManagerState,
    pub seat_state: SeatState<Compositor>,
    pub data_device_state: DataDeviceState,
    pub xdg_decoration_state: XdgDecorationState,
    pub popups: PopupManager,
    /// Latest explicit popup grab, kept so client-side destruction can be
    /// completed before the next input event.
    pub popup_grab: Option<PopupGrab<Compositor>>,
    pub text_input: super::text_input::TextInputState,
    pub cursor_shape: smithay::wayland::cursor_shape::CursorShapeManagerState,
    pub viewporter: smithay::wayland::viewporter::ViewporterState,
    // Includes subsurfaces, cursors and unmapped surfaces with fractional scale objects.
    pub fractional_surfaces: HashMap<ObjectId, WlSurface>,
    pub(super) sharp: super::sharp::Sharp,
    pub fractional_scale: smithay::wayland::fractional_scale::FractionalScaleManagerState,
    pub activation: smithay::wayland::xdg_activation::XdgActivationState,
    pub xdg_foreign: smithay::wayland::xdg_foreign::XdgForeignState,
    pub relative_pointer: smithay::wayland::relative_pointer::RelativePointerManagerState,
    pub pointer_constraints: smithay::wayland::pointer_constraints::PointerConstraintsState,
    /// Remember the constraint we activated so a keyboard focus callback
    /// can release it without querying the (possibly already locked) pointer.
    pub(super) constraint_target: Option<(WlSurface, PointerHandle<Self>)>,
    pub last_user_serial: Option<(smithay::utils::Serial, std::time::Instant, WlSurface)>,
    pub cursor_dirty: bool,

    pub seat: Seat<Self>,

    /// Current cursor status from Wayland clients, updated by SeatHandler::cursor_image
    pub cursor_status: smithay::input::pointer::CursorImageStatus,

    /// Set by surface commit, cleared after rendering
    pub needs_redraw: bool,

    /// Generation of the current selection; also fences asynchronous pipe reads.
    pub clipboard_revision: u64,

    /// Keep each paste's selection stable while its recipient uses it.
    pub clipboard_paste: super::clipboard::PasteGate,
    pub ime_paste_pending: bool,
    pub deferred_input: std::collections::VecDeque<crate::input::InputEventData>,

    /// Requests are deferred until Smithay has installed the client's source.
    pub clipboard_pending_mimes: Vec<String>,
    pub(super) page_reader: super::clipboard::PageReader,
    pub clipboard_readback: Option<super::clipboard::Readback>,
    pub clipboard_notice: Option<(u64, &'static str, bool)>,
    pub binary_clipboard_enabled: bool,

    /// Hidden windows remain addressable by toolbar and activation requests.
    pub minimized_windows: HashMap<ObjectId, (Window, Point<i32, Logical>)>,
    pub minimized_window_order: Vec<ObjectId>,
    pub normal_geometry: HashMap<ObjectId, smithay::utils::Rectangle<i32, Logical>>,
    pub placed_dialogs: HashSet<ObjectId>,

    /// Window list changed — needs broadcast to frontend
    pub taskbar_dirty: bool,

    /// Currently focused surface ID for taskbar highlighting
    pub focused_surface_id: Option<u32>,

    /// Registry of active window surfaces (stable order for taskbar)
    pub window_registry: Vec<WlSurface>,
    /// Stable for the lifetime of a toplevel, including taskbar reordering.
    pub window_keys: HashMap<ObjectId, uuid::Uuid>,
    /// Bumped on each commit in a toplevel's surface tree; previews skip unchanged windows.
    pub window_content_seq: HashMap<ObjectId, u64>,

    /// Surface protocol IDs that were identified as dialogs at creation time
    pub dialog_surfaces: HashSet<ObjectId>,

    /// Whether keyboard focus needs to be re-sent after the first pointer enter.
    /// Chromium's Ozone/Wayland layer may ignore keyboard events received before
    /// wl_pointer.enter, so we re-send wl_keyboard.enter on first pointer motion.
    pub kbd_focus_needs_reenter: bool,
}

impl Compositor {
    pub fn new(event_loop: &mut EventLoop<Self>, display: Display<Self>) -> Self {
        let dh = display.handle();
        let socket_name = Self::init_wayland_listener(display, event_loop);
        Self::from_display(dh, socket_name, event_loop.get_signal())
    }

    fn from_display(dh: DisplayHandle, socket_name: OsString, loop_signal: LoopSignal) -> Self {
        let start_time = std::time::Instant::now();
        let compositor_state = CompositorState::new::<Self>(&dh);
        let xdg_shell_state = XdgShellState::new::<Self>(&dh);
        let shm_state = ShmState::new::<Self>(&dh, vec![]);
        let popups = PopupManager::default();
        let output_manager_state = OutputManagerState::new_with_xdg_output::<Self>(&dh);
        let data_device_state = DataDeviceState::new::<Self>(&dh);
        let xdg_decoration_state = XdgDecorationState::new::<Self>(&dh);
        let text_input = super::text_input::TextInputState::new(&dh);
        let cursor_shape =
            smithay::wayland::cursor_shape::CursorShapeManagerState::new::<Self>(&dh);
        let viewporter = smithay::wayland::viewporter::ViewporterState::new::<Self>(&dh);
        let fractional_scale =
            smithay::wayland::fractional_scale::FractionalScaleManagerState::new::<Self>(&dh);
        let activation = smithay::wayland::xdg_activation::XdgActivationState::new::<Self>(&dh);
        let xdg_foreign = smithay::wayland::xdg_foreign::XdgForeignState::new::<Self>(&dh);
        let relative_pointer =
            smithay::wayland::relative_pointer::RelativePointerManagerState::new::<Self>(&dh);
        let pointer_constraints =
            smithay::wayland::pointer_constraints::PointerConstraintsState::new::<Self>(&dh);

        let mut seat_state = SeatState::new();
        let mut seat: Seat<Self> = seat_state.new_wl_seat(&dh, "ivnc");
        crate::input::repeat::advertise_seat_v10::<Self>(&dh, seat.global().unwrap());
        seat.add_keyboard(Default::default(), 200, 0).unwrap();
        seat.add_pointer();

        let space = Space::default();

        log::info!("Native Wayland desktop: Pixman/SHM; text-input-v3, cursor-shape, viewporter, fractional-scale, xdg-activation/foreign, relative-pointer/constraints enabled");

        Self {
            start_time,
            display_handle: dh,
            space,
            device_fit: false,
            pointer_view: None,
            loop_signal,
            socket_name,
            compositor_state,
            xdg_shell_state,
            shm_state,
            output_manager_state,
            seat_state,
            data_device_state,
            xdg_decoration_state,
            text_input,
            cursor_shape,
            viewporter,
            fractional_scale,
            fractional_surfaces: HashMap::new(),
            sharp: Default::default(),
            activation,
            xdg_foreign,
            relative_pointer,
            pointer_constraints,
            constraint_target: None,
            last_user_serial: None,
            cursor_dirty: true,
            popups,
            popup_grab: None,
            seat,
            cursor_status: smithay::input::pointer::CursorImageStatus::default_named(),
            needs_redraw: false,
            clipboard_revision: 0,
            page_reader: Default::default(),
            clipboard_paste: Default::default(),
            ime_paste_pending: false,
            deferred_input: Default::default(),
            clipboard_readback: None,
            clipboard_notice: None,
            clipboard_pending_mimes: Vec::new(),
            binary_clipboard_enabled: false,
            minimized_windows: HashMap::new(),
            minimized_window_order: Vec::new(),
            normal_geometry: HashMap::new(),
            placed_dialogs: HashSet::new(),
            taskbar_dirty: false,
            focused_surface_id: None,
            window_registry: Vec::new(),
            window_keys: HashMap::new(),
            window_content_seq: HashMap::new(),
            dialog_surfaces: HashSet::new(),
            kbd_focus_needs_reenter: true,
        }
    }

    fn init_wayland_listener(
        display: Display<Compositor>,
        event_loop: &mut EventLoop<Self>,
    ) -> OsString {
        let listening_socket = ListeningSocketSource::new_auto().unwrap();
        let socket_name = listening_socket.socket_name().to_os_string();
        let loop_handle = event_loop.handle();

        loop_handle
            .insert_source(listening_socket, move |client_stream, _, state| {
                state
                    .display_handle
                    .insert_client(client_stream, Arc::new(ClientState::default()))
                    .unwrap();
            })
            .expect("Failed to init the wayland event source.");

        loop_handle
            .insert_source(
                Generic::new(display, Interest::READ, Mode::Level),
                |_, display, state| {
                    unsafe {
                        display.get_mut().dispatch_clients(state).unwrap();
                    }
                    Ok(PostAction::Continue)
                },
            )
            .unwrap();

        socket_name
    }

    pub fn surface_under(
        &self,
        pos: Point<f64, Logical>,
    ) -> Option<(WlSurface, Point<f64, Logical>)> {
        self.window_under(pos).and_then(|(window, location)| {
            window
                .surface_under(pos - location.to_f64(), WindowSurfaceType::ALL)
                .map(|(s, p)| (s, (p + location).to_f64()))
        })
    }
}

#[derive(Default)]
pub struct ClientState {
    pub compositor_state: CompositorClientState,
    pub(super) paste_reads: std::sync::Mutex<super::clipboard::PasteHistory>,
}

impl ClientData for ClientState {
    fn initialized(&self, _client_id: ClientId) {}
    fn disconnected(&self, _client_id: ClientId, _reason: DisconnectReason) {}
}

#[cfg(test)]
pub(crate) mod text_input_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use smithay::{
        backend::input::ButtonState,
        input::pointer::ButtonEvent,
        reexports::wayland_server::{protocol::wl_compositor::WlCompositor, Resource},
        utils::SERIAL_COUNTER,
    };
    use std::{io::Write, os::unix::net::UnixStream, sync::mpsc, time::Duration};

    #[test]
    fn restoring_keyboard_focus_inside_a_pointer_grab_does_not_deadlock() {
        let (done, result) = mpsc::channel();
        let thread = std::thread::spawn(move || {
            let events = EventLoop::<Compositor>::try_new().unwrap();
            let mut display = Display::new().unwrap();
            let mut dh = display.handle();
            let mut state =
                Compositor::from_display(dh.clone(), OsString::new(), events.get_signal());
            let (server, mut peer) = UnixStream::pair().unwrap();
            let client = dh
                .insert_client(server, Arc::new(ClientState::default()))
                .unwrap();
            let compositor = client
                .create_resource::<WlCompositor, _, Compositor>(&dh, 1, ())
                .unwrap();
            // wl_compositor.create_surface (opcode 0, 12 bytes) on a private socket pair.
            for id in [2, 3] {
                for word in [compositor.id().protocol_id(), 12 << 16, id] {
                    peer.write_all(&word.to_ne_bytes()).unwrap();
                }
            }
            display.dispatch_clients(&mut state).unwrap();
            let surface = client.object_from_protocol_id::<WlSurface>(&dh, 2).unwrap();
            let other = client.object_from_protocol_id::<WlSurface>(&dh, 3).unwrap();
            let pointer = state.seat.get_pointer().unwrap();
            let keyboard = state.seat.get_keyboard().unwrap();
            pointer.button(
                &mut state,
                &ButtonEvent {
                    button: 0x111,
                    state: ButtonState::Pressed,
                    serial: SERIAL_COUNTER.next_serial(),
                    time: 1,
                },
            );
            // with_grab holds PointerHandle::inner just as PopupPointerGrab::unset
            // does when it restores the keyboard focus to the popup's parent.
            pointer
                .with_grab(|_, _| {
                    keyboard.set_focus(
                        &mut state,
                        Some(surface.clone()),
                        SERIAL_COUNTER.next_serial(),
                    );
                    // A constraint may already have been removed by Smithay on leave.
                    // Returning to the same root keeps it, changing roots releases it.
                    state.constraint_target = Some((surface.clone(), pointer.clone()));
                    keyboard.set_focus(&mut state, None, SERIAL_COUNTER.next_serial());
                    keyboard.set_focus(&mut state, Some(surface), SERIAL_COUNTER.next_serial());
                    assert!(state.constraint_target.is_some());
                    keyboard.set_focus(
                        &mut state,
                        Some(other.clone()),
                        SERIAL_COUNTER.next_serial(),
                    );
                    assert!(state.constraint_target.is_none());
                })
                .unwrap();
            assert_eq!(keyboard.current_focus(), Some(other));
            assert!(state.taskbar_dirty);
            done.send(()).unwrap();
        });
        result
            .recv_timeout(Duration::from_secs(3))
            .expect("keyboard focus hung inside the pointer grab");
        thread.join().unwrap();
    }
}
