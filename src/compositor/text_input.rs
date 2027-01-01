//! Browser IME commits delivered to the enabled text-input-v3 instance.
//!
//! Smithay's text-input manager forwards requests to an external input method.
//! iVnc is itself the input method, so it owns enable/commit state directly.
use super::{clipboard::PasteGate, observer::TextFocus, Compositor};
use smithay::reexports::{
    wayland_protocols::wp::text_input::zv3::server::{
        zwp_text_input_manager_v3::{self, ZwpTextInputManagerV3},
        zwp_text_input_v3::{self, ContentHint, ContentPurpose, ZwpTextInputV3},
    },
    wayland_server::{
        backend::{ClientId, ObjectId},
        protocol::wl_surface::WlSurface,
        Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource, WEnum,
    },
};
use smithay::{backend::input::KeyState, input::keyboard::Keycode, utils::SERIAL_COUNTER};
use std::sync::Mutex;

struct SurroundingUpdate {
    fingerprint: u64,
    matched_revision: Option<u64>,
    selection: BarSelection,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub enum BarSelection {
    // Chrome omits surrounding text for an empty new tab.
    #[default]
    EmptyOrAll,
    End,
    Middle,
}

#[derive(Default)]
pub struct InputState {
    serial: u32,
    enabled: bool,
    ever_enabled: bool,
    pending_enabled: Option<bool>,
    purpose: u32,
    last_url: bool,
    sensitive: bool,
    multiline: bool,
    pending_content_type: Option<(u32, bool, bool)>,
    cursor: Option<[i32; 4]>,
    pending_cursor: Option<[i32; 4]>,
    surrounding_fingerprint: Option<u64>,
    selection: BarSelection,
    pending_surrounding: Option<SurroundingUpdate>,
}

impl InputState {
    fn reset(&mut self) {
        *self = Self {
            serial: self.serial,
            ever_enabled: self.ever_enabled,
            ..Default::default()
        };
    }

    pub(super) fn enable(&mut self) {
        self.pending_enabled = Some(true);
        self.pending_content_type = Some((0, false, false));
        self.pending_cursor = None;
        self.pending_surrounding = None;
    }

    fn set_content_type(&mut self, purpose: ContentPurpose, hint: WEnum<ContentHint>) {
        let hints = u32::from(hint);
        let sensitive = matches!(purpose, ContentPurpose::Password | ContentPurpose::Pin)
            || hints & (ContentHint::HiddenText | ContentHint::SensitiveData).bits() != 0;
        let multiline = hints & ContentHint::Multiline.bits() != 0;
        self.last_url = purpose == ContentPurpose::Url && !sensitive && !multiline;
        self.pending_content_type = Some((purpose as u32, sensitive, multiline));
        if sensitive {
            self.pending_surrounding = None;
        }
    }

    pub(super) fn set_surrounding_text(
        &mut self,
        text: &str,
        cursor: i32,
        anchor: i32,
        gate: &PasteGate,
    ) {
        let sensitive = self
            .pending_content_type
            .map_or(self.sensitive, |(_, sensitive, _)| sensitive);
        if sensitive {
            return;
        }
        // Wayland cursor offsets are UTF-8 byte indices. Retain no editor
        // text, and ignore cursor-only moves when checking for an insertion.
        self.pending_surrounding = Some(SurroundingUpdate {
            selection: if cursor.min(anchor) < 0 || cursor.max(anchor) as usize != text.len() {
                BarSelection::Middle
            } else if cursor.min(anchor) == 0 {
                BarSelection::EmptyOrAll
            } else {
                BarSelection::End
            },
            fingerprint: xxhash_rust::xxh64::xxh64(text.as_bytes(), 0),
            matched_revision: text
                .get(..cursor as usize)
                .and_then(|s| gate.matching_revision(s)),
        });
    }

    pub(super) fn commit(&mut self) -> Option<u64> {
        if let Some(enabled) = self.pending_enabled.take() {
            self.enabled = enabled;
            self.ever_enabled |= enabled;
            self.cursor = None;
            self.surrounding_fingerprint = None;
            self.selection = BarSelection::default();
        }
        if !self.enabled {
            // Chrome can omit an unchanged URL purpose when Ctrl+T moves
            // from a URL field to the omnibox on the same surface. Retain
            // only that hint across disable, never the caret or selection.
            let last_url = self.last_url;
            self.reset();
            self.last_url = last_url;
            return None;
        }
        if let Some((purpose, sensitive, multiline)) = self.pending_content_type.take() {
            self.purpose = purpose;
            self.sensitive = sensitive;
            self.multiline = multiline;
        }
        if let Some(cursor) = self.pending_cursor.take() {
            self.cursor = Some(cursor);
        }
        if self.sensitive {
            self.surrounding_fingerprint = None;
            return None;
        }
        // The first update after enable establishes the editor's baseline.
        let update = self.pending_surrounding.take()?;
        self.selection = update.selection;
        let previous = self.surrounding_fingerprint.replace(update.fingerprint)?;
        if previous == update.fingerprint {
            return None;
        }
        update.matched_revision
    }

    fn bar_selection(&self) -> Option<BarSelection> {
        // A page's <input type=url> has the same purpose. Require Chrome's
        // nonzero omnibox caret in the toolbar (surface-local logical pixels).
        (self.enabled
            && self.last_url
            && !self.sensitive
            && !self.multiline
            && self.pending_enabled.is_none()
            && self.pending_content_type.is_none()
            && self.pending_cursor.is_none()
            && self.pending_surrounding.is_none()
            && matches!(self.cursor, Some([_, 40..=76, width, height]) if width > 0 && height > 0))
        .then_some(self.selection)
    }
}

#[derive(Default)]
pub struct TextInputState {
    instances: Vec<ZwpTextInputV3>,
    focus: Option<WlSurface>,
    pub dirty: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum ReadFocus {
    Blocked,
    Field(Option<u64>),
    Page,
}

impl TextInputState {
    pub fn new(dh: &DisplayHandle) -> Self {
        dh.create_global::<Compositor, ZwpTextInputManagerV3, _>(1, ());
        Self::default()
    }

    pub(super) fn refresh_caret(&mut self, surface: &WlSurface) {
        self.dirty |= self.focus.as_ref() == Some(surface);
    }

    pub fn set_focus(&mut self, surface: Option<&WlSurface>) {
        if self.focus.as_ref() == surface {
            return;
        }
        self.instances.retain(Resource::is_alive);
        for instance in &self.instances {
            if let Some(old) = self
                .focus
                .as_ref()
                .filter(|s| s.id().same_client_as(&instance.id()))
            {
                instance.leave(old);
                let mut state = instance
                    .data::<Mutex<InputState>>()
                    .unwrap()
                    .lock()
                    .unwrap();
                state.reset();
            }
        }
        self.focus = surface.cloned();
        self.dirty = true;
        for instance in &self.instances {
            if let Some(surface) = surface.filter(|s| s.id().same_client_as(&instance.id())) {
                instance.enter(surface);
            }
        }
    }

    /// False means the focused editor did not enable this protocol. Never infer
    /// support just from a client having bound the manager.
    fn commit_text(&self, text: &str) -> bool {
        // Keep every event below Wayland's maximum message size.
        if text.len() > 48 * 1024 || text.contains('\0') {
            return false;
        }
        let Some((instance, serial)) = self.enabled_instance() else {
            return false;
        };
        instance.commit_string(Some(text.to_owned()));
        instance.done(serial);
        true
    }

    fn enabled_instance(&self) -> Option<(&ZwpTextInputV3, u32)> {
        let focus = self.focus.as_ref().filter(|s| s.is_alive())?;
        for instance in self
            .instances
            .iter()
            .rev()
            .filter(|i| i.is_alive() && i.id().same_client_as(&focus.id()))
        {
            let state = instance
                .data::<Mutex<InputState>>()
                .unwrap()
                .lock()
                .unwrap();
            if state.enabled {
                return Some((instance, state.serial));
            }
        }
        None
    }

    fn focused_client(&self, object: &ObjectId) -> bool {
        self.focus
            .as_ref()
            .is_some_and(|s| s.is_alive() && s.id().same_client_as(object))
    }

    pub(super) fn read_focus(&self) -> ReadFocus {
        let mut focus = ReadFocus::Page;
        for instance in self
            .instances
            .iter()
            .filter(|i| i.is_alive() && self.focused_client(&i.id()))
        {
            let state = instance
                .data::<Mutex<InputState>>()
                .unwrap()
                .lock()
                .unwrap();
            // Shift+Tab can unindent text in a multiline editor.
            let unsafe_to_leave = |(purpose, sensitive, multiline)| {
                sensitive || multiline || purpose == ContentPurpose::Terminal as u32
            };
            if state.pending_content_type.is_some_and(unsafe_to_leave)
                || (state.enabled
                    && unsafe_to_leave((state.purpose, state.sensitive, state.multiline)))
            {
                return ReadFocus::Blocked;
            }
            if state.enabled || state.pending_enabled == Some(true) {
                focus = ReadFocus::Field(
                    state
                        .pending_surrounding
                        .as_ref()
                        .map(|s| s.fingerprint)
                        .or(state.surrounding_fingerprint),
                );
            }
        }
        focus
    }

    pub fn focus_state(&self) -> TextFocus {
        let Some(focus) = self.focus.as_ref().filter(|surface| surface.is_alive()) else {
            return TextFocus::None;
        };
        let mut was_enabled = false;
        for instance in self
            .instances
            .iter()
            .rev()
            .filter(|instance| instance.is_alive() && instance.id().same_client_as(&focus.id()))
        {
            let state = instance
                .data::<Mutex<InputState>>()
                .unwrap()
                .lock()
                .unwrap();
            if state.enabled {
                return if matches!(state.purpose, 8 | 9) {
                    TextFocus::Password
                } else {
                    TextFocus::Text
                };
            }
            was_enabled |= state.ever_enabled;
        }
        if was_enabled {
            TextFocus::None
        } else {
            TextFocus::Unknown
        }
    }
}

impl Compositor {
    pub fn address_bar(&self) -> Option<BarSelection> {
        let surface = self.seat.get_keyboard()?.current_focus()?;
        if self.text_input.focus.as_ref() != Some(&surface)
            || self.toplevel_surface(&surface) != surface
            || self.dialog_surfaces.contains(&surface.id())
        {
            return None;
        }
        let (input, _) = self.text_input.enabled_instance()?;
        let state = input.data::<Mutex<InputState>>()?.lock().ok()?;
        state.bar_selection()
    }

    pub fn commit_text(&mut self, text: &str) -> bool {
        if !self.text_input.commit_text(text) {
            return false;
        }
        // Some pages only update suggestions on keyup. Forward a tap without changing XKB state.
        self.tap_after_text_commit();
        true
    }

    fn tap_after_text_commit(&mut self) {
        const KEY_RO: Keycode = Keycode::new(89 + 8);
        let Some(keyboard) = self.seat.get_keyboard() else {
            return;
        };
        if keyboard.current_focus() != self.text_input.focus
            || keyboard.pressed_keys().contains(&KEY_RO)
        {
            return;
        }
        let mapped = keyboard.with_xkb_state(self, |ctx| {
            let xkb = ctx.xkb().lock().unwrap();
            // SAFETY: the keymap is only borrowed while the XKB guard is held.
            let map = unsafe { xkb.keymap() };
            (0..map.num_layouts_for_key(KEY_RO)).any(|layout| {
                (0..map.num_levels_for_key(KEY_RO, layout))
                    .any(|level| !map.key_get_syms_by_level(KEY_RO, layout, level).is_empty())
            })
        });
        if mapped {
            return;
        }
        let time = self.start_time.elapsed().as_millis() as u32;
        for state in [KeyState::Pressed, KeyState::Released] {
            let serial = SERIAL_COUNTER.next_serial();
            keyboard.input_forward(self, KEY_RO, state, serial, time, false);
        }
    }

    /// Only editor capabilities and caret geometry leave the compositor. Never
    /// expose surrounding text (especially passwords) to browser viewers.
    pub fn text_input_message(&self) -> String {
        let focus = self.text_input.focus.as_ref().filter(|s| s.is_alive());
        let top = focus.map(|s| self.toplevel_surface(s));
        let key = top
            .as_ref()
            .and_then(|s| self.window_keys.get(&s.id()))
            .map(uuid::Uuid::to_string);
        let mut enabled = false;
        let mut purpose = 0;
        let mut cursor = None;
        if let Some(surface) = focus {
            for instance in self
                .text_input
                .instances
                .iter()
                .rev()
                .filter(|i| i.is_alive() && i.id().same_client_as(&surface.id()))
            {
                let data = instance
                    .data::<Mutex<InputState>>()
                    .unwrap()
                    .lock()
                    .unwrap();
                if !data.enabled {
                    continue;
                }
                enabled = true;
                purpose = data.purpose;
                // Popup/subsurface coordinates require their own transforms;
                // omit those rather than send a misleading desktop position.
                if top.as_ref() == Some(surface) {
                    cursor = data.cursor.and_then(|rect| {
                        let window = self.window_for_surface(surface)?;
                        let location = self.space.element_location(&window)?;
                        // Smithay maps the window geometry, which may be
                        // inset from the wl_surface origin by decorations.
                        let origin = location - window.geometry().loc;
                        if let Some(view) = self.window_view(&window) {
                            return Some(view.caret(rect, origin, self.output_scale()));
                        }
                        Some(super::coordinates::desktop_rect(
                            rect,
                            origin,
                            self.output_scale(),
                        ))
                    });
                }
                break;
            }
        }
        serde_json::json!({"type":"text_input", "data": {
            "protocol":1, "commit":1, "enabled":enabled, "focus":key, "purpose":purpose, "cursor":cursor
        }})
        .to_string()
    }
}

impl GlobalDispatch<ZwpTextInputManagerV3, ()> for Compositor {
    fn bind(
        _: &mut Self,
        _: &DisplayHandle,
        _: &Client,
        resource: New<ZwpTextInputManagerV3>,
        _: &(),
        init: &mut DataInit<'_, Self>,
    ) {
        init.init(resource, ());
    }
}

impl Dispatch<ZwpTextInputManagerV3, ()> for Compositor {
    fn request(
        state: &mut Self,
        _: &Client,
        _: &ZwpTextInputManagerV3,
        request: zwp_text_input_manager_v3::Request,
        _: &(),
        _: &DisplayHandle,
        init: &mut DataInit<'_, Self>,
    ) {
        if let zwp_text_input_manager_v3::Request::GetTextInput { id, seat } = request {
            let input = init.init(id, Mutex::new(InputState::default()));
            if smithay::input::Seat::<Compositor>::from_resource(&seat).as_ref()
                != Some(&state.seat)
            {
                return;
            }
            if let Some(focus) = state
                .text_input
                .focus
                .as_ref()
                .filter(|s| s.id().same_client_as(&input.id()))
            {
                input.enter(focus);
            }
            state.text_input.instances.push(input);
        }
    }
}

impl Dispatch<ZwpTextInputV3, Mutex<InputState>> for Compositor {
    fn request(
        state: &mut Self,
        _: &Client,
        input: &ZwpTextInputV3,
        request: zwp_text_input_v3::Request,
        data: &Mutex<InputState>,
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
        let mut data = data.lock().unwrap();
        // Serial counts every commit, including commits made while unfocused.
        if matches!(request, zwp_text_input_v3::Request::Commit) {
            data.serial = data.serial.wrapping_add(1);
        }
        if !state.text_input.focused_client(&input.id()) {
            return;
        }
        match request {
            zwp_text_input_v3::Request::Enable => data.enable(),
            zwp_text_input_v3::Request::Disable => data.pending_enabled = Some(false),
            zwp_text_input_v3::Request::SetSurroundingText {
                text,
                cursor,
                anchor,
            } => {
                data.set_surrounding_text(&text, cursor, anchor, &state.clipboard_paste);
            }
            zwp_text_input_v3::Request::SetContentType {
                purpose: WEnum::Value(purpose),
                hint,
            } => data.set_content_type(purpose, hint),
            zwp_text_input_v3::Request::SetCursorRectangle {
                x,
                y,
                width,
                height,
            } => {
                data.pending_cursor = Some([x, y, width.max(0), height.max(0)]);
            }
            zwp_text_input_v3::Request::Commit => {
                let matched_revision = data.commit();
                state.text_input.dirty = true;
                // Acknowledge the surrounding-text/cursor updates too: Chromium
                // holds subsequent state changes until this exact serial arrives.
                input.done(data.serial);
                drop(data);
                if state.clipboard_paste.busy()
                    && state
                        .text_input
                        .enabled_instance()
                        .is_some_and(|(active, _)| active == input)
                {
                    if let Some(focus) = &state.text_input.focus {
                        state.clipboard_paste.text_commit(
                            focus,
                            matched_revision,
                            std::time::Instant::now(),
                        );
                    }
                }
            }
            _ => {}
        }
    }

    fn destroyed(state: &mut Self, _: ClientId, resource: &ZwpTextInputV3, _: &Mutex<InputState>) {
        state.text_input.instances.retain(|i| i != resource);
        state.text_input.dirty = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chrome_url_input_needs_a_toolbar_caret_and_a_committed_selection() {
        let mut state = InputState::default();
        let gate = PasteGate::default();
        state.enable();
        state.set_content_type(ContentPurpose::Url, WEnum::Value(ContentHint::empty()));
        for cursor in [[12, 98, 0, 15], [157, 55, 0, 15], [157, 120, 1, 17]] {
            state.pending_cursor = Some(cursor);
            state.commit();
            assert_eq!(state.bar_selection(), None);
        }
        state.pending_enabled = Some(false);
        state.commit();
        state.enable();
        state.pending_cursor = Some([157, 55, 1, 17]);
        state.commit();
        assert_eq!(state.bar_selection(), Some(BarSelection::EmptyOrAll));
        for (cursor, anchor, selection) in [
            (0, 5, BarSelection::EmptyOrAll),
            (4, 4, BarSelection::Middle),
            (4, 5, BarSelection::End),
            (5, 4, BarSelection::End),
            (5, 5, BarSelection::End),
        ] {
            state.set_surrounding_text("页25", cursor, anchor, &gate);
            assert_eq!(state.bar_selection(), None);
            state.commit();
            assert_eq!(state.bar_selection(), Some(selection));
        }
        state.reset();
        state.enable();
        state.pending_cursor = Some([157, 55, 1, 17]);
        state.commit();
        assert_eq!(state.bar_selection(), None);
    }

    #[test]
    fn only_new_surrounding_text_committed_in_the_same_editor_counts() {
        let mut state = InputState::default();
        let gate = PasteGate::default();
        state.enable();
        state.set_surrounding_text("before", 6, 6, &gate);
        assert!(state.surrounding_fingerprint.is_none());
        assert_eq!(state.commit(), None);
        let before = state.surrounding_fingerprint.unwrap();
        state.pending_cursor = Some([1, 2, 3, 4]);
        assert_eq!(state.commit(), None);
        assert_eq!(state.surrounding_fingerprint, Some(before));

        state.set_surrounding_text("after", 5, 5, &gate);
        state.enable();
        assert!(state.pending_surrounding.is_none());
        assert_eq!(state.surrounding_fingerprint, Some(before));
        state.commit();
        assert!(state.surrounding_fingerprint.is_none());
        state.set_surrounding_text("other", 5, 5, &gate);
        state.commit();
        state.set_surrounding_text("pending", 7, 7, &gate);
        state.reset(); // focus left with an uncommitted update
        assert!(state.surrounding_fingerprint.is_none());
        assert!(state.pending_surrounding.is_none());
        assert!(state.ever_enabled);
    }

    #[test]
    fn password_pin_and_sensitive_fields_discard_updates_in_either_request_order() {
        let gate = PasteGate::default();
        for (purpose, hint) in [
            (ContentPurpose::Password, ContentHint::empty()),
            (ContentPurpose::Pin, ContentHint::empty()),
            (ContentPurpose::Normal, ContentHint::HiddenText),
            (ContentPurpose::Normal, ContentHint::SensitiveData),
        ] {
            let mut state = InputState::default();
            state.enable();
            state.set_surrounding_text("", 0, 0, &gate);
            state.commit();
            state.set_surrounding_text("x", 1, 1, &gate);
            state.set_content_type(purpose, WEnum::Value(hint));
            assert!(state.pending_surrounding.is_none());
            state.set_surrounding_text("xx", 2, 2, &gate);
            assert!(state.pending_surrounding.is_none());
            assert_eq!(state.commit(), None);
            assert!(state.surrounding_fingerprint.is_none());
            state.set_surrounding_text("xxx", 3, 3, &gate);
            assert!(state.pending_surrounding.is_none());
        }
    }

    #[test]
    fn editor_attributes_are_double_buffered_and_disabled_state_is_empty() {
        let mut state = InputState {
            pending_enabled: Some(true),
            pending_content_type: Some((6, false, false)),
            pending_cursor: Some([20, 30, 1, 18]),
            ..Default::default()
        };
        assert!(!state.enabled);
        assert_eq!(state.purpose, 0);
        assert_eq!(state.cursor, None);
        state.commit();
        assert!(state.enabled);
        assert!(state.ever_enabled);
        assert_eq!(state.purpose, 6);
        assert_eq!(state.cursor, Some([20, 30, 1, 18]));
        state.pending_enabled = Some(false);
        state.commit();
        assert!(!state.enabled);
        assert!(state.ever_enabled);
        assert_eq!(state.purpose, 0);
        assert_eq!(state.cursor, None);
    }
}
