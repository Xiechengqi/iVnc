use super::*;
use smithay::{
    backend::input::KeyState,
    input::keyboard::{FilterResult, Keycode, XkbConfig},
    reexports::wayland_server::Resource,
    utils::SERIAL_COUNTER,
};
use std::{
    io::{ErrorKind, Read, Write},
    os::unix::net::UnixStream,
};

const REGISTRY: u32 = 2;
pub(crate) const COMPOSITOR: u32 = 3;
pub(crate) const SEAT: u32 = 4;
const MANAGER: u32 = 5;
const SURFACE: u32 = 6;
const KEYBOARD: u32 = 7;
pub(crate) const INPUT: u32 = 8;

#[derive(Debug, PartialEq)]
enum Event {
    Commit(String),
    Done(u32),
    Press(u32),
    Release(u32),
    Modifiers,
}
use Event::*;

pub(crate) struct Editor {
    pub(crate) state: Compositor,
    display: Display<Compositor>,
    pub(crate) peer: UnixStream,
}

pub(crate) fn wl_string(words: &[u32]) -> String {
    let bytes = words[1..].iter().flat_map(|w| w.to_ne_bytes());
    String::from_utf8(bytes.take(words[0] as usize - 1).collect()).unwrap()
}

impl Editor {
    pub(crate) fn new() -> Self {
        let events = EventLoop::<Compositor>::try_new().unwrap();
        let display = Display::new().unwrap();
        let mut dh = display.handle();
        let state = Compositor::from_display(dh.clone(), OsString::new(), events.get_signal());
        let (server, peer) = UnixStream::pair().unwrap();
        peer.set_nonblocking(true).unwrap();
        let client = dh
            .insert_client(server, Arc::new(ClientState::default()))
            .unwrap();
        let mut editor = Self {
            state,
            display,
            peer,
        };
        editor.request(1, 1, &[REGISTRY]); // wl_display.get_registry
        editor.dispatch();
        let globals = editor.messages();
        for (name, id) in [
            ("wl_compositor", COMPOSITOR),
            ("wl_seat", SEAT),
            ("zwp_text_input_manager_v3", MANAGER),
        ] {
            let (_, _, global) = globals
                .iter()
                .find(|(_, _, args)| wl_string(&args[1..]) == name)
                .unwrap();
            let mut bind = global.clone();
            bind.push(id);
            editor.request(REGISTRY, 0, &bind);
        }
        editor.request(COMPOSITOR, 0, &[SURFACE]);
        editor.request(SEAT, 1, &[KEYBOARD]);
        editor.request(MANAGER, 1, &[INPUT, SEAT]);
        editor.dispatch();
        let surface = client
            .object_from_protocol_id::<WlSurface>(&dh, SURFACE)
            .unwrap();
        let keyboard = editor.state.seat.get_keyboard().unwrap();
        if std::env::var_os("XKB_DEFAULT_LAYOUT").is_some() {
            editor.set_layout("us");
        }
        keyboard.set_focus(
            &mut editor.state,
            Some(surface),
            SERIAL_COUNTER.next_serial(),
        );
        editor.enable(true);
        editor
    }

    pub(crate) fn request(&mut self, object: u32, opcode: u32, args: &[u32]) {
        let size = (args.len() as u32 + 2) * 4;
        for word in [object, size << 16 | opcode].iter().chain(args) {
            self.peer.write_all(&word.to_ne_bytes()).unwrap();
        }
    }

    pub(crate) fn dispatch(&mut self) {
        self.display.dispatch_clients(&mut self.state).unwrap();
    }

    pub(crate) fn enable(&mut self, enabled: bool) {
        self.request(INPUT, if enabled { 1 } else { 2 }, &[]);
        self.request(INPUT, 7, &[]); // commit
        self.dispatch();
        self.messages();
    }

    fn set_layout(&mut self, layout: &str) {
        let keyboard = self.state.seat.get_keyboard().unwrap();
        let config = XkbConfig {
            layout,
            ..Default::default()
        };
        keyboard.set_xkb_config(&mut self.state, config).unwrap();
        self.messages();
    }

    pub(crate) fn messages(&mut self) -> Vec<(u32, u32, Vec<u32>)> {
        self.display.flush_clients().unwrap();
        let mut bytes = Vec::new();
        let err = self.peer.read_to_end(&mut bytes).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::WouldBlock);
        let mut words = bytes
            .chunks_exact(4)
            .map(|b| u32::from_ne_bytes(b.try_into().unwrap()));
        let mut messages = Vec::new();
        while let Some(id) = words.next() {
            let header = words.next().unwrap();
            let len = (header >> 16) as usize / 4 - 2;
            messages.push((id, header & 0xffff, words.by_ref().take(len).collect()));
        }
        messages
    }

    fn events(&mut self) -> Vec<Event> {
        self.messages()
            .into_iter()
            .map(|(id, op, args)| match (id, op, args.as_slice()) {
                (INPUT, 3, text) => Commit(wl_string(text)),
                (INPUT, 5, &[serial]) => Done(serial),
                (KEYBOARD, 3, &[_, _, code, 1]) => Press(code),
                (KEYBOARD, 3, &[_, _, code, 0]) => Release(code),
                (KEYBOARD, 4, _) => Modifiers,
                _ => panic!("unexpected event {id} {op} {args:?}"),
            })
            .collect()
    }
}

pub(crate) fn assert_commit_with_tap(inject: impl FnOnce(&mut Compositor, &str)) {
    let mut editor = Editor::new();
    let keyboard = editor.state.seat.get_keyboard().unwrap();
    let surface = keyboard.current_focus().unwrap();
    let last = (
        SERIAL_COUNTER.next_serial(),
        editor.state.start_time,
        surface,
    );
    editor.state.last_user_serial = Some(last.clone());
    inject(&mut editor.state, "上海");
    assert_eq!(
        editor.events(),
        [Commit("上海".into()), Done(1), Press(89), Release(89)]
    );
    assert_eq!(editor.state.last_user_serial, Some(last));
    assert!(keyboard.pressed_keys().is_empty());
}

#[test]
fn viewer_commit_has_one_tap_after_done() {
    assert_commit_with_tap(|state, text| state.inject_committed_text(text, None, None));
}

#[test]
fn refused_commit_and_paste_fallback_do_not_tap() {
    let mut editor = Editor::new();
    assert!(!editor.state.commit_text("a\0b"));
    assert!(!editor.state.commit_text(&"x".repeat(48 * 1024 + 1)));
    assert!(editor.events().is_empty());
    editor.enable(false);
    assert!(!editor.state.commit_text("上海"));
    assert!(editor.events().is_empty());
    editor.state.inject_committed_text("上海", None, None);
    assert_eq!(
        editor.events(),
        [
            Press(29),
            Modifiers,
            Press(47),
            Release(47),
            Release(29),
            Modifiers
        ]
    );
}

#[test]
fn held_shift_stays_down_and_held_ro_is_not_tapped() {
    let mut editor = Editor::new();
    let keyboard = editor.state.seat.get_keyboard().unwrap();
    for code in [50, 97] {
        keyboard.input::<(), _>(
            &mut editor.state,
            Keycode::new(code),
            KeyState::Pressed,
            SERIAL_COUNTER.next_serial(),
            0,
            |_, _, _| FilterResult::Forward,
        );
        editor.messages();
        let held = keyboard.pressed_keys();
        let mods = keyboard.modifier_state();
        assert!(mods.shift);
        assert!(editor.state.commit_text("上海"));
        let mut expected = vec![Commit("上海".into()), Done(1)];
        if code == 50 {
            expected.extend([Press(89), Release(89)]);
        }
        assert_eq!(editor.events(), expected);
        assert_eq!(keyboard.pressed_keys(), held);
        assert_eq!(keyboard.modifier_state(), mods);
    }
}

#[test]
fn ro_has_no_symbol_at_any_level_of_the_seat_keymap() {
    let mut editor = Editor::new();
    let keyboard = editor.state.seat.get_keyboard().unwrap();
    keyboard.with_xkb_state(&mut editor.state, |ctx| {
        let xkb = ctx.xkb().lock().unwrap();
        // SAFETY: the keymap is only borrowed while the XKB guard is held.
        let map = unsafe { xkb.keymap() };
        let key = Keycode::new(97);
        assert_eq!(map.key_by_name("AB11"), Some(key));
        for layout in 0..map.num_layouts() {
            for level in 0..map.num_levels_for_key(key, layout).max(1) {
                assert!(map.key_get_syms_by_level(key, layout, level).is_empty());
            }
        }
    });
}

#[test]
fn ro_mapped_in_another_layout_or_only_with_shift_is_not_tapped() {
    let mut editor = Editor::new();
    editor.set_layout("us,jp");
    assert!(editor.state.commit_text("上海"));
    assert_eq!(editor.events(), [Commit("上海".into()), Done(1)]);

    let keyboard = editor.state.seat.get_keyboard().unwrap();
    let map = r#"xkb_keymap {
        xkb_keycodes { include "evdev" };
        xkb_types { include "complete" };
        xkb_compatibility { include "complete" };
        xkb_symbols { include "pc+us" key <AB11> { [ NoSymbol, underscore ] }; };
    };"#;
    keyboard
        .set_keymap_from_string(&mut editor.state, map.into())
        .unwrap();
    editor.messages();
    assert!(editor.state.commit_text("上海"));
    assert_eq!(editor.events(), [Commit("上海".into()), Done(1)]);
}

#[test]
fn different_keyboard_surface_of_the_same_client_gets_no_tap() {
    let mut editor = Editor::new();
    let keyboard = editor.state.seat.get_keyboard().unwrap();
    let client = keyboard.current_focus().unwrap().client().unwrap();
    editor.request(COMPOSITOR, 0, &[9]);
    editor.dispatch();
    let other = client
        .object_from_protocol_id::<WlSurface>(&editor.display.handle(), 9)
        .unwrap();
    editor.state.text_input.set_focus(Some(&other));
    editor.enable(true);
    assert!(editor.state.commit_text("上海"));
    assert_eq!(editor.events(), [Commit("上海".into()), Done(2)]);
}

mod page;
