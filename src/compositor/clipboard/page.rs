//! A private Ctrl+C is never a desktop selection. Intercept set_selection
//! before Smithay cancels the old owner or offers the copy to any client.
use super::{Compositor, ReadPipe, Snapshot};
use crate::{
    agent::page::{excalidraw_copy, PageText},
    compositor::{observer::TextFocus, text_input::ReadFocus},
};
use smithay::{
    backend::input::KeyState,
    input::{
        dnd::Source,
        keyboard::{
            keysyms::{KEY_Control_L, KEY_Escape, KEY_Home, KEY_Shift_L, KEY_Tab, KEY_a, KEY_c},
            FilterResult, Keycode, Keysym,
        },
    },
    reexports::wayland_server::{
        backend::ClientId,
        delegate_dispatch, delegate_global_dispatch,
        protocol::{
            wl_data_device::{self, WlDataDevice},
            wl_data_device_manager::WlDataDeviceManager,
            wl_data_source::WlDataSource,
            wl_surface::WlSurface,
        },
        Client, DataInit, Dispatch, DisplayHandle, Resource,
    },
    utils::{Serial, SERIAL_COUNTER},
    wayland::selection::data_device::{
        set_data_device_focus, set_data_device_selection, DataDeviceState, DataDeviceUserData,
        DataSourceUserData,
    },
};
use std::{
    collections::{BTreeMap, HashMap},
    sync::Arc,
    task::Poll,
    time::{Duration, Instant},
};

const TIMEOUT: Duration = Duration::from_millis(1500);
const FOCUS_WAIT: Duration = Duration::from_millis(100);
const MIN_CHARS: usize = 200;
const HTML_LIMIT: usize = 2 * 1024 * 1024;
const HTML_RESERVE: Duration = Duration::from_millis(100);

#[derive(Default)]
pub(in crate::compositor) struct PageReader {
    pub(super) owner: Option<WlDataSource>,
    active: Option<Read>,
    // Keep the last private serial per client even after timeout or takeover.
    // A tardy set_selection must never enter the normal clipboard pipeline.
    private: HashMap<ClientId, Serial>,
}

struct Read {
    focus: WlSurface,
    revision: u64,
    deadline: Instant,
    field: Option<u64>,
    retried: bool,
    stage: Stage,
}

enum Stage {
    Saving {
        pipes: Vec<ReadPipe>,
        total: usize,
    },
    Ready,
    Leaving(Instant),
    Waiting(Serial),
    Receiving {
        plain: Option<ReadPipe>,
        html: Option<ReadPipe>,
    },
    Formatting {
        result: std::sync::mpsc::Receiver<Option<PageText>>,
        fallback: Option<PageText>,
    },
}

impl Compositor {
    pub fn cancel_read_page(&mut self) {
        self.page_reader.active = None;
    }

    // Pipe writes don't wake the Wayland socket. One pipeful per video
    // frame would time out on a large HTML offer at low frame rates.
    pub fn page_read_wakeup(&self, now: Instant) -> Option<Instant> {
        let read = self.page_reader.active.as_ref()?;
        let interval = match read.stage {
            Stage::Waiting(_) | Stage::Leaving(_) => Duration::from_millis(10),
            _ => Duration::from_millis(2),
        };
        Some(read.deadline.min(now + interval))
    }

    pub fn poll_read_page(
        &mut self,
        part: u32,
        find: Option<TextFocus>,
        now: Instant,
    ) -> Poll<Option<PageText>> {
        let active = self.page_reader.active.take();
        let Some(keyboard) = self.seat.get_keyboard() else {
            return Poll::Ready(None);
        };
        let Some(focus) = keyboard.current_focus().filter(|s| s.is_alive()) else {
            return Poll::Ready(None);
        };
        let field = self.text_input.read_focus();
        let mods = keyboard.modifier_state();
        if field == ReadFocus::Blocked
            || self.clipboard_paste.busy()
            || !keyboard.pressed_keys().is_empty()
            || mods.shift
            || mods.alt
            || mods.ctrl
            || mods.logo
        {
            return Poll::Ready(None);
        }
        let mut read = match active {
            Some(read)
                if read.focus == focus
                    && read.revision == self.clipboard_revision
                    && (now < read.deadline || matches!(read.stage, Stage::Formatting { .. })) =>
            {
                read
            }
            Some(_) => return Poll::Ready(None),
            None => {
                let Some(stage) = self.save_owner(&focus) else {
                    return Poll::Ready(None);
                };
                Read {
                    focus,
                    revision: self.clipboard_revision,
                    deadline: now + TIMEOUT,
                    field: None,
                    retried: false,
                    stage,
                }
            }
        };
        let result = read.advance(self, part, field, find, now);
        if result.is_pending() {
            self.page_reader.active = Some(read);
        }
        result
    }

    // A client may destroy its previous wl_data_source as soon as it copies
    // again. Pin *every* representation first, without decoding, aliasing or
    // publishing it. Other clients and compositor-owned offers stay in place.
    fn save_owner(&self, focus: &WlSurface) -> Option<Stage> {
        let Some(owner) = self
            .page_reader
            .owner
            .as_ref()
            .filter(|s| s.is_alive() && s.id().same_client_as(&focus.id()))
        else {
            return Some(Stage::Ready);
        };
        let mut mimes = owner.metadata()?.mime_types;
        mimes.sort();
        mimes.dedup();
        if mimes.is_empty() || mimes.len() > 64 {
            return None;
        }
        let pipes = mimes
            .into_iter()
            .map(|mime| request(owner, mime))
            .collect::<Option<_>>()?;
        Some(Stage::Saving { pipes, total: 0 })
    }

    // Resolve every key before the first press. The US position of 'a'
    // would send Ctrl+Q on AZERTY. Dispatch the complete sequence
    // synchronously, including Ctrl+Shift+Home to collapse the selection at
    // the top. No lease release, focus change or user key can interleave.
    fn page_keys(&mut self, focus: &WlSurface, keys: &[(u32, bool)]) -> Option<Serial> {
        let client = focus.client()?;
        let keyboard = self.seat.get_keyboard()?;
        let keys = keyboard.with_xkb_state(self, |ctx| {
            let map = ctx.xkb().lock().unwrap();
            let layout = map.active_layout();
            keys.iter()
                .map(|&(sym, down)| {
                    let code = (9..=255).map(Keycode::new).find(|&code| {
                        map.raw_syms_for_key_in_layout(code, layout) == [Keysym::new(sym)]
                    })?;
                    Some((code, down))
                })
                .collect::<Option<Vec<_>>>()
        })?;
        let time = self.start_time.elapsed().as_millis() as u32;
        let first = SERIAL_COUNTER.next_serial();
        let mut last = first;
        for (code, down) in keys {
            last = SERIAL_COUNTER.next_serial();
            keyboard.input::<(), _>(
                self,
                code,
                if down {
                    KeyState::Pressed
                } else {
                    KeyState::Released
                },
                last,
                time,
                |_, _, _| FilterResult::Forward,
            );
        }
        // A window can disappear before its still-connected client answers.
        let backend = self.display_handle.backend_handle();
        self.page_reader
            .private
            .retain(|id, _| backend.get_client_data(id.clone()).is_ok());
        self.page_reader.private.insert(client.id(), last);
        Some(first)
    }

    fn private_selection(
        &mut self,
        client: &Client,
        source: Option<&WlDataSource>,
        serial: Serial,
    ) -> bool {
        let Some(last) = self.page_reader.private.get_mut(&client.id()) else {
            return false;
        };
        // While the lease holds the seat, the application may use a newer
        // serial (e.g. a focus event) than the Ctrl+C press in its reply.
        if serial > *last {
            if !self.page_reader.active.as_ref().is_some_and(|read| {
                matches!(read.stage, Stage::Waiting(_) | Stage::Receiving { .. })
                    && read.focus.client().is_some_and(|c| c.id() == client.id())
            }) {
                return false;
            }
            *last = serial;
        }
        let Some(source) = source else { return true };
        let focused = self.seat.get_keyboard().and_then(|kb| kb.current_focus());
        if let Some(read) = &mut self.page_reader.active {
            if matches!(read.stage, Stage::Waiting(first) if serial >= first)
                && focused.as_ref() == Some(&read.focus)
                && read.focus.client().is_some_and(|c| c.id() == client.id())
                && Instant::now() < read.deadline
                && self.text_input.read_focus() != ReadFocus::Blocked
            {
                let mimes = source.metadata().map(|m| m.mime_types).unwrap_or_default();
                let plain = ["text/plain;charset=utf-8", "text/plain", "UTF8_STRING"]
                    .into_iter()
                    .find(|m| mimes.iter().any(|t| t == m))
                    .and_then(|mime| request(source, mime.to_owned()));
                let html = plain
                    .as_ref()
                    .and_then(|_| mimes.into_iter().find(|mime| mime == "text/html"))
                    .and_then(|mime| request(source, mime));
                read.stage = Stage::Receiving { plain, html };
            }
        }
        source.cancelled();
        // Refresh the application's own clipboard cache after cancellation.
        if focused
            .and_then(|s| s.client())
            .is_some_and(|c| c.id() == client.id())
        {
            set_data_device_focus(&self.display_handle, &self.seat, None);
            set_data_device_focus(&self.display_handle, &self.seat, Some(client.clone()));
        }
        true
    }
}

fn request(source: &WlDataSource, mime: String) -> Option<ReadPipe> {
    let (pipe, fd) = ReadPipe::open(mime)?;
    Source::send(source, &pipe.mime, fd);
    Some(pipe)
}

fn usable_text(bytes: &[u8], previous: Option<u64>, focus: ReadFocus) -> Option<&str> {
    let text = std::str::from_utf8(bytes).ok()?.trim_end_matches('\0');
    if focus != ReadFocus::Page
        || text.trim().chars().nth(MIN_CHARS - 1).is_none()
        || excalidraw_copy(text)
        || previous.is_some_and(|hash| hash == xxhash_rust::xxh64::xxh64(text.as_bytes(), 0))
    {
        return None;
    }
    Some(text)
}

impl Read {
    fn leave_field(
        &mut self,
        state: &mut Compositor,
        close_find: bool,
        now: Instant,
    ) -> Poll<Option<PageText>> {
        // Escape can dismiss dialogs. Reserve it for the tracked browser search.
        let keys: &[_] = if close_find {
            &[(KEY_Escape, true), (KEY_Escape, false)]
        } else {
            &[
                (KEY_Shift_L, true),
                (KEY_Tab, true),
                (KEY_Tab, false),
                (KEY_Shift_L, false),
            ]
        };
        if state.page_keys(&self.focus, keys).is_none() {
            return Poll::Ready(None);
        }
        self.stage = Stage::Leaving(now + FOCUS_WAIT);
        Poll::Pending
    }

    fn advance(
        &mut self,
        state: &mut Compositor,
        part: u32,
        field: ReadFocus,
        find: Option<TextFocus>,
        now: Instant,
    ) -> Poll<Option<PageText>> {
        if let Some(expected) = find {
            // Saving the clipboard can take several polls. Only the wait
            // after Escape may span a change from text focus to page focus.
            let safe = match self.stage {
                Stage::Saving { .. } | Stage::Ready => state.text_input.focus_state() == expected,
                Stage::Leaving(_) => true,
                _ => field == ReadFocus::Page,
            };
            if !safe {
                return Poll::Ready(None);
            }
        }
        match &mut self.stage {
            Stage::Saving { pipes, total } => {
                for pipe in pipes.iter_mut() {
                    if pipe.drain(total).is_err() {
                        return Poll::Ready(None);
                    }
                }
                if pipes.iter().any(|p| p.file.is_some()) {
                    return Poll::Pending;
                }
                if !state
                    .page_reader
                    .owner
                    .as_ref()
                    .is_some_and(Resource::is_alive)
                {
                    return Poll::Ready(None);
                }
                let formats: BTreeMap<String, Arc<[u8]>> =
                    pipes.drain(..).map(|p| (p.mime, p.bytes.into())).collect();
                set_data_device_selection(
                    &state.display_handle,
                    &state.seat,
                    formats.keys().cloned().collect(),
                    Snapshot {
                        bytes: Arc::default(),
                        revision: self.revision,
                        formats: Arc::new(formats),
                    },
                );
                state.page_reader.owner = None;
                self.stage = Stage::Ready;
            }
            Stage::Leaving(until) if now < *until => return Poll::Pending,
            Stage::Waiting(_) => return Poll::Pending,
            Stage::Formatting { result, fallback } => {
                return match result.try_recv() {
                    Ok(page) => Poll::Ready(page),
                    Err(std::sync::mpsc::TryRecvError::Empty) if now < self.deadline => {
                        Poll::Pending
                    }
                    Err(_) => Poll::Ready(fallback.take()),
                };
            }
            Stage::Receiving { plain, html } => {
                // Drain both pipes even when the client writes HTML first.
                // Optional rich data must not hold a complete text copy hostage.
                if let Some(rich) = html {
                    let mut total = rich.bytes.len();
                    if rich.drain_limited(&mut total, HTML_LIMIT).is_err() {
                        *html = None;
                    }
                }
                if let Some(pipe) = plain {
                    let mut total = pipe.bytes.len();
                    if pipe.drain(&mut total).is_err() {
                        return Poll::Ready(None);
                    }
                    if pipe.file.is_some() {
                        return Poll::Pending;
                    }
                    if let Some(text) = usable_text(&pipe.bytes, self.field, field) {
                        let rich = html.as_mut().filter(|_| now + HTML_RESERVE < self.deadline);
                        if rich.as_ref().is_some_and(|p| p.file.is_some()) {
                            return Poll::Pending;
                        }
                        let fallback = PageText::from_copy(text, part);
                        if let Some(rich) = rich.filter(|p| !p.bytes.is_empty()) {
                            if let Some(result) = crate::agent::page::rich_copy(
                                std::mem::take(&mut pipe.bytes),
                                std::mem::take(&mut rich.bytes),
                                part,
                            ) {
                                self.stage = Stage::Formatting { result, fallback };
                                return Poll::Pending;
                            }
                        }
                        return Poll::Ready(fallback);
                    }
                }
                if self.retried {
                    return Poll::Ready(None);
                }
                if let ReadFocus::Field(Some(hash)) = field {
                    self.field = Some(hash);
                }
                self.retried = true;
                return self.leave_field(state, false, now);
            }
            Stage::Leaving(_) | Stage::Ready => {}
        }
        if matches!(self.stage, Stage::Ready) && (find.is_some() || field != ReadFocus::Page) {
            if let ReadFocus::Field(hash) = field {
                self.field = hash;
            }
            return self.leave_field(state, find.is_some(), now);
        }
        if field != ReadFocus::Page {
            return Poll::Ready(None);
        }
        let Some(first) = state.page_keys(
            &self.focus,
            &[
                (KEY_Control_L, true),
                (KEY_a, true),
                (KEY_a, false),
                (KEY_c, true),
                (KEY_c, false),
                (KEY_Shift_L, true),
                (KEY_Home, true),
                (KEY_Home, false),
                (KEY_Shift_L, false),
                (KEY_Control_L, false),
            ],
        ) else {
            return Poll::Ready(None);
        };
        self.stage = Stage::Waiting(first);
        Poll::Pending
    }
}

// Same delegates as Smithay's delegate_data_device!, apart from SetSelection.
// SelectionHandler::new_selection is too late to prevent replacing the owner.
delegate_global_dispatch!(Compositor: [WlDataDeviceManager: ()] => DataDeviceState);
delegate_dispatch!(Compositor: [WlDataDeviceManager: ()] => DataDeviceState);
delegate_dispatch!(Compositor: [WlDataSource: DataSourceUserData] => DataDeviceState);

impl Dispatch<WlDataDevice, DataDeviceUserData> for Compositor {
    fn request(
        state: &mut Self,
        client: &Client,
        device: &WlDataDevice,
        request: wl_data_device::Request,
        data: &DataDeviceUserData,
        dh: &DisplayHandle,
        init: &mut DataInit<'_, Self>,
    ) {
        if let wl_data_device::Request::SetSelection { ref source, serial } = request {
            if state.private_selection(client, source.as_ref(), serial.into()) {
                return;
            }
            if state
                .seat
                .get_keyboard()
                .is_some_and(|kb| kb.client_of_object_has_focus(&device.id()))
            {
                state.page_reader.owner = source.clone();
            }
        }
        <DataDeviceState as Dispatch<WlDataDevice, DataDeviceUserData, Self>>::request(
            state, client, device, request, data, dh, init,
        );
    }
}
