// Exercise the real data-device dispatch and pass the pipe FDs over the
// fixture's private Wayland socket. No compositor loop or desktop required.
use super::*;
use crate::compositor::observer::TextFocus;
use rustix::net::{recvmsg, RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags};
use smithay::wayland::selection::data_device::current_data_device_selection_userdata;
use std::{
    fs::File,
    io::IoSliceMut,
    mem::MaybeUninit,
    task::Poll,
    time::{Duration, Instant},
};

const CLIPBOARD: u32 = 10;
const DEVICE: u32 = 11;
const SOURCE: u32 = 12;

impl Compositor {
    fn read_page(&mut self, part: u32, now: Instant) -> Poll<Option<crate::agent::page::PageText>> {
        self.poll_read_page(part, None, now)
    }
}

fn words(text: &str) -> Vec<u32> {
    let mut data = text.as_bytes().to_vec();
    data.push(0);
    let mut result = vec![data.len() as u32];
    data.resize(data.len().next_multiple_of(4), 0);
    result.extend(
        data.chunks_exact(4)
            .map(|b| u32::from_ne_bytes(b.try_into().unwrap())),
    );
    result
}

impl Editor {
    fn page() -> Self {
        let mut e = Self::new();
        e.enable(false);
        e.request(1, 1, &[9]);
        e.dispatch();
        let (_, _, mut bind) = e
            .messages()
            .into_iter()
            .find(|(id, _, args)| *id == 9 && wl_string(&args[1..]) == "wl_data_device_manager")
            .unwrap();
        bind.push(CLIPBOARD);
        e.request(9, 0, &bind);
        e.request(CLIPBOARD, 1, &[DEVICE, SEAT]);
        e.dispatch();
        e.messages();
        e
    }

    fn select(&mut self, source: u32, serial: u32, types: &[&str]) {
        self.request(CLIPBOARD, 0, &[source]);
        for mime in types {
            self.request(source, 0, &words(mime));
        }
        self.request(DEVICE, 1, &[source, serial]);
        self.dispatch();
    }

    fn writers(&mut self) -> Vec<File> {
        self.display.flush_clients().unwrap();
        let mut files = Vec::new();
        let mut data = [0; 8192];
        let mut space = [MaybeUninit::uninit(); 512];
        let mut control = RecvAncillaryBuffer::new(&mut space);
        loop {
            match recvmsg(
                &self.peer,
                &mut [IoSliceMut::new(&mut data)],
                &mut control,
                RecvFlags::CMSG_CLOEXEC,
            ) {
                Ok(result) => assert_ne!(result.bytes, 0),
                Err(rustix::io::Errno::AGAIN) => break,
                Err(e) => panic!("{e}"),
            }
            for msg in control.drain() {
                if let RecvAncillaryMessage::ScmRights(fds) = msg {
                    files.extend(fds.map(File::from));
                }
            }
        }
        files
    }

    fn keys(&mut self) -> Vec<(u32, u32, u32)> {
        self.messages()
            .into_iter()
            .filter_map(|(id, op, args)| {
                (id == KEYBOARD && op == 3).then(|| (args[0], args[2], args[3]))
            })
            .collect()
    }

    fn copy_serial(&mut self) -> u32 {
        let keys = self.keys();
        assert_eq!(
            keys.iter()
                .map(|&(_, k, down)| (k, down))
                .collect::<Vec<_>>(),
            [
                (29, 1),
                (30, 1),
                (30, 0),
                (46, 1),
                (46, 0),
                (42, 1),
                (102, 1),
                (102, 0),
                (42, 0),
                (29, 0),
            ]
        );
        assert!(self
            .state
            .seat
            .get_keyboard()
            .unwrap()
            .pressed_keys()
            .is_empty());
        keys[3].0
    }

    fn copy_reply(&mut self, id: u32, serial: u32, text: &str) {
        self.select(id, serial, &["text/plain", "image/png"]);
        let mut writers = self.writers();
        assert_eq!(writers.len(), 1);
        writers[0].write_all(text.as_bytes()).unwrap();
    }

    fn clipboard_is(&mut self, revision: u64, expected: &[(&str, &[u8])]) {
        assert_eq!(self.state.clipboard_revision, revision);
        assert!(self.state.clipboard_notice.is_none());
        assert!(self.state.clipboard_pending_mimes.is_empty());
        assert!(self.state.read_clipboard().is_none());
        let snapshot = current_data_device_selection_userdata(&self.state.seat);
        if expected.is_empty() {
            assert!(snapshot.is_none());
        } else {
            let snapshot = snapshot.unwrap();
            for &(mime, bytes) in expected {
                assert_eq!(snapshot.for_mime(mime).unwrap().bytes.as_ref(), bytes);
            }
        }
    }
}

#[test]
fn readall_uses_the_active_layout_and_never_sends_ctrl_q_on_azerty() {
    let mut e = Editor::page();
    e.set_layout("fr");
    assert!(e.state.read_page(1, Instant::now()).is_pending());
    let keys = e.keys();
    assert_eq!(keys[1].1, 16); // A on AZERTY
    assert!(!keys.iter().any(|&(_, code, _)| code == 30)); // Q on AZERTY
    e.state.cancel_read_page();
    e.set_layout("ru"); // no plain Latin a or c
    assert_eq!(e.state.read_page(1, Instant::now()), Poll::Ready(None));
    assert!(e.keys().is_empty());
}

#[test]
fn readall_checks_for_home_before_sending_any_keys() {
    let mut e = Editor::page();
    let keyboard = e.state.seat.get_keyboard().unwrap();
    let map = r#"xkb_keymap {
        xkb_keycodes { include "evdev" };
        xkb_types { include "complete" };
        xkb_compatibility { include "complete" };
        xkb_symbols { include "pc+us" replace key <HOME> { [ NoSymbol ] }; };
    };"#;
    keyboard
        .set_keymap_from_string(&mut e.state, map.into())
        .unwrap();
    e.messages();
    assert_eq!(e.state.read_page(1, Instant::now()), Poll::Ready(None));
    assert!(e.keys().is_empty());
}

#[test]
fn readall_preserves_every_type_when_the_copying_client_owned_the_clipboard() {
    let mut e = Editor::page();
    e.select(
        SOURCE,
        1,
        &["text/html", "application/test", "text/plain", "UTF8_STRING"],
    );
    // Complete the user's ordinary text-only browser sync.
    assert!(e.state.read_clipboard().is_none());
    e.writers().pop().unwrap().write_all(b"user").unwrap();
    assert!(e.state.read_clipboard().is_some());
    let now = Instant::now();
    assert!(e.state.read_page(1, now).is_pending());
    let formats: [(&str, &[u8]); 4] = [
        ("UTF8_STRING", b"variant"),
        ("application/test", &[0, 0xff, 7]),
        ("text/html", b"<b>user</b>"),
        ("text/plain", b"user"),
    ];
    let writers = e.writers();
    assert_eq!(writers.len(), formats.len());
    for (mut writer, (_, bytes)) in writers.into_iter().zip(formats) {
        writer.write_all(bytes).unwrap();
    }
    assert!(e.state.read_page(1, now).is_pending());
    let serial = e.copy_serial();
    e.request(SOURCE, 1, &[]); // Chrome may discard its old data source.
    let text = "文章".repeat(100);
    e.copy_reply(SOURCE + 1, serial, &text);
    let Poll::Ready(Some(page)) = e.state.read_page(1, now) else {
        panic!()
    };
    assert!(page.prompt().ends_with(&text));
    e.clipboard_is(1, &formats);
}

#[test]
fn readall_delayed_offers_after_timeout_stop_and_takeover_never_replace_or_sync() {
    for end in ["timeout", "stop", "takeover"] {
        let mut e = Editor::page();
        e.state
            .install_clipboard_formats(Arc::from(&b"user"[..]), &[]);
        e.messages();
        let now = Instant::now();
        assert!(e.state.read_page(1, now).is_pending());
        let serial = e.copy_serial();
        if end == "timeout" {
            assert!(e
                .state
                .read_page(1, now + Duration::from_millis(1499))
                .is_pending());
            assert_eq!(
                e.state.read_page(1, now + Duration::from_millis(1500)),
                Poll::Ready(None)
            );
        } else {
            e.state.cancel_read_page();
        }
        if end == "takeover" {
            e.state
                .install_clipboard_formats(Arc::from(&b"new"[..]), &[]);
        }
        e.select(SOURCE, serial, &["text/plain", "image/png"]);
        assert!(e.writers().is_empty());
        if end == "takeover" {
            e.clipboard_is(2, &[("text/plain", b"new")]);
        } else {
            e.clipboard_is(1, &[("text/plain", b"user"), ("UTF8_STRING", b"user")]);
        }
        // The next human copy remains ordinary clipboard input.
        e.select(
            SOURCE + 1,
            SERIAL_COUNTER.next_serial().into(),
            &["text/plain"],
        );
        assert_eq!(e.state.clipboard_pending_mimes, ["text/plain"]);
    }
}

#[test]
fn readall_cancels_an_open_transfer_on_timeout_stop_or_focus_loss() {
    for end in ["timeout", "stop", "focus"] {
        let mut e = Editor::page();
        e.state
            .install_clipboard_formats(Arc::from(&b"original"[..]), &[]);
        e.messages();
        let now = Instant::now();
        assert!(e.state.read_page(1, now).is_pending());
        let serial = e.copy_serial();
        e.select(SOURCE, serial, &["text/plain", "text/html"]);
        let mut writers = e.writers();
        assert_eq!(writers.len(), 2);
        writers[0].write_all(&[b'X'; 201]).unwrap();
        assert!(e.state.read_page(1, now).is_pending());
        let almost = now + Duration::from_millis(1499);
        let until = now + Duration::from_millis(1500);
        assert_eq!(e.state.next_input_wakeup(almost), Some(until));
        match end {
            "timeout" => assert_eq!(e.state.read_page(1, until), Poll::Ready(None)),
            "focus" => {
                let kb = e.state.seat.get_keyboard().unwrap();
                kb.set_focus(&mut e.state, None, SERIAL_COUNTER.next_serial());
                assert_eq!(e.state.read_page(1, now), Poll::Ready(None));
            }
            _ => e.state.cancel_read_page(),
        }
        assert!(e.state.page_read_wakeup(now).is_none());
        for mut writer in writers {
            assert_eq!(
                writer.write(b"late").unwrap_err().kind(),
                ErrorKind::BrokenPipe
            );
        }
        e.clipboard_is(1, &[("text/plain", b"original")]);
    }
}

#[test]
fn readall_accepts_a_long_retry_without_extending_the_original_deadline() {
    let mut e = Editor::page();
    let now = Instant::now();
    assert!(e.state.read_page(1, now).is_pending());
    let serial = e.copy_serial();
    e.copy_reply(SOURCE, serial, "short search query");
    assert!(e.state.read_page(1, now).is_pending());
    e.keys();
    let retry = now + Duration::from_millis(110);
    assert!(e.state.read_page(1, retry).is_pending());
    let serial = e.copy_serial();
    let text = "长".repeat(200);
    e.copy_reply(SOURCE + 1, serial, &text);
    let Poll::Ready(Some(page)) = e.state.read_page(1, now + Duration::from_millis(1499)) else {
        panic!();
    };
    assert!(page.prompt().ends_with(&text));
    e.clipboard_is(0, &[]);
}

#[test]
fn readall_treats_excalidraw_program_data_as_no_text_but_keeps_articles() {
    let json = serde_json::json!({
        "type": "excalidraw/clipboard",
        "elements": [],
        "appState": {},
        "files": {},
        "padding": "x".repeat(220),
    })
    .to_string();
    for program_data in [true, false] {
        let mut e = Editor::page();
        let now = Instant::now();
        assert!(e.state.read_page(1, now).is_pending());
        let serial = e.copy_serial();
        let text = if program_data {
            json.clone()
        } else {
            format!("An article about drawing exports.\n{json}\nThe article continues.")
        };
        e.copy_reply(SOURCE, serial, &text);
        if !program_data {
            let Poll::Ready(Some(page)) = e.state.read_page(1, now) else {
                panic!()
            };
            assert!(page.prompt().contains(&json));
            continue;
        }
        assert!(e.state.read_page(1, now).is_pending());
        assert_eq!(
            e.events(),
            [
                Press(42),
                Modifiers,
                Press(15),
                Release(15),
                Release(42),
                Modifiers
            ]
        );
        let retry = now + Duration::from_millis(110);
        assert!(e.state.read_page(1, retry).is_pending());
        let serial = e.copy_serial();
        e.copy_reply(SOURCE + 1, serial, &text);
        assert_eq!(e.state.read_page(1, retry), Poll::Ready(None));
    }
}

#[test]
fn readall_leaves_the_field_and_retries_a_short_or_identical_copy_just_once() {
    for short in [true, false] {
        let mut e = Editor::page();
        let now = Instant::now();
        let field = "搜".repeat(205);
        if !short {
            e.enable(true);
            let mut args = words(&field);
            args.extend([0, 0]);
            e.request(INPUT, 3, &args);
            e.request(INPUT, 7, &[]);
            e.dispatch();
            assert!(e.state.read_page(1, now).is_pending());
            assert_eq!(
                e.events(),
                [
                    Done(4),
                    Press(42),
                    Modifiers,
                    Press(15),
                    Release(15),
                    Release(42),
                    Modifiers
                ]
            );
            e.enable(false);
        }
        let first = now + Duration::from_millis(110);
        assert!(e.state.read_page(1, first).is_pending());
        let serial = e.copy_serial();
        let reply = if short { "短".repeat(199) } else { field };
        e.copy_reply(SOURCE, serial, &reply);
        assert!(e.state.read_page(1, first).is_pending());
        assert_eq!(
            e.events(),
            [
                Press(42),
                Modifiers,
                Press(15),
                Release(15),
                Release(42),
                Modifiers
            ]
        );
        let retry = first + Duration::from_millis(110);
        assert!(e.state.read_page(1, retry).is_pending());
        let serial = e.copy_serial();
        e.copy_reply(SOURCE + 1, serial, &reply);
        assert_eq!(e.state.read_page(1, retry), Poll::Ready(None));
        assert!(e.keys().is_empty());
        e.clipboard_is(0, &[]);
    }
}

#[test]
fn readall_availability_follows_the_focused_app_and_input_type() {
    use smithay::wayland::{compositor::with_states, shell::xdg::XdgToplevelSurfaceData};

    let mut e = Editor::page();
    let focus = e
        .state
        .seat
        .get_keyboard()
        .unwrap()
        .current_focus()
        .unwrap();
    for (id, available) in [
        (None, false),
        (Some("org.gnome.Terminal"), false),
        (Some("org.kde.konsole.desktop"), false),
        (Some("chromium"), true),
    ] {
        with_states(&focus, |states| {
            states
                .data_map
                .get_or_insert_threadsafe(XdgToplevelSurfaceData::default)
                .lock()
                .unwrap()
                .app_id = id.map(str::to_owned);
        });
        assert_eq!(e.state.observer_scene().can_read_page, available);
    }
    e.state.dialog_surfaces.insert(focus.id());
    assert!(!e.state.observer_scene().can_read_page);
    e.state.dialog_surfaces.remove(&focus.id());
    e.enable(true);
    assert!(e.state.observer_scene().can_read_page);
    e.request(INPUT, 5, &[0x200, 0]); // Multiline, even before commit.
    e.dispatch();
    assert!(!e.state.observer_scene().can_read_page);
}

#[test]
fn readall_closes_find_once_and_only_copies_after_focus_leaves_the_field() {
    for end in ["page", "no field", "still typing", "focus lost", "cancel"] {
        let mut e = Editor::page();
        e.enable(end != "no field");
        let find = Some(e.state.text_input.focus_state());
        let now = Instant::now();
        assert!(e.state.poll_read_page(1, find, now).is_pending());
        assert_eq!(e.events(), [Press(1), Release(1)]); // Escape
        let after = now + Duration::from_millis(100);
        assert!(e
            .state
            .poll_read_page(1, find, after - Duration::from_millis(1))
            .is_pending());
        assert!(e.keys().is_empty());
        match end {
            "page" | "no field" => {
                e.enable(false);
                assert!(e.state.poll_read_page(1, find, after).is_pending());
                let serial = e.copy_serial();
                e.copy_reply(SOURCE, serial, &"字".repeat(220));
                assert!(matches!(
                    e.state.poll_read_page(1, find, after),
                    Poll::Ready(Some(_))
                ));
            }
            "cancel" => e.state.cancel_read_page(),
            _ => {
                if end == "focus lost" {
                    let keyboard = e.state.seat.get_keyboard().unwrap();
                    keyboard.set_focus(&mut e.state, None, SERIAL_COUNTER.next_serial());
                }
                assert_eq!(e.state.poll_read_page(1, find, after), Poll::Ready(None));
            }
        }
        assert!(e.keys().is_empty());
        assert!(e.state.page_read_wakeup(after).is_none());
    }
}

#[test]
fn readall_does_not_send_escape_if_find_focus_is_already_gone() {
    let mut e = Editor::page();
    assert_eq!(
        e.state
            .poll_read_page(1, Some(TextFocus::Text), Instant::now()),
        Poll::Ready(None)
    );
    assert!(e.keys().is_empty());
}

#[test]
fn readall_refuses_password_pin_sensitive_terminal_and_a_field_that_kept_focus() {
    for (hint, purpose) in [(0, 8), (0, 9), (0x40, 0), (0x80, 0), (0x200, 0), (0, 13)] {
        let mut e = Editor::page();
        e.enable(true);
        e.request(INPUT, 5, &[hint, purpose]);
        e.dispatch();
        assert_eq!(e.state.read_page(1, Instant::now()), Poll::Ready(None));
        assert!(e.keys().is_empty());
        e.request(INPUT, 7, &[]);
        e.dispatch();
        assert_eq!(e.state.read_page(1, Instant::now()), Poll::Ready(None));
        assert!(e.keys().is_empty());
    }
    let mut e = Editor::page();
    e.enable(true);
    let now = Instant::now();
    assert!(e.state.read_page(1, now).is_pending());
    assert_eq!(e.keys().len(), 4);
    assert_eq!(
        e.state.read_page(1, now + Duration::from_millis(101)),
        Poll::Ready(None)
    );
    assert!(e.keys().is_empty());
}

#[test]
fn readall_takes_html_from_the_same_private_offer_and_does_not_wait_for_it_past_the_deadline() {
    for slow in [true, false] {
        let mut e = Editor::page();
        let now = Instant::now();
        assert!(e.state.read_page(1, now).is_pending());
        let serial = e.copy_serial();
        e.select(SOURCE, serial, &["text/plain", "text/html", "image/jpeg"]);
        let mut writers = e.writers();
        assert_eq!(writers.len(), 2);
        let text = format!("Title\n{}", "字".repeat(220));
        writers.remove(0).write_all(text.as_bytes()).unwrap();
        if !slow {
            writers
                .pop()
                .unwrap()
                .write_all(br#"<a href="https://example.org/">Title</a>"#)
                .unwrap();
        }
        assert!(e.state.read_page(1, now).is_pending());
        let mut page = e.state.read_page(1, now + Duration::from_millis(1450));
        if !slow {
            for _ in 0..100 {
                if page.is_ready() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(2));
                page = e.state.read_page(1, now + Duration::from_millis(1450));
            }
        }
        let Poll::Ready(Some(page)) = page else {
            panic!()
        };
        let internal = serde_json::to_string(&page).unwrap();
        assert_eq!(internal.contains("https://example.org/"), !slow);
        assert!(page.prompt().ends_with(&text));
        e.clipboard_is(0, &[]);
    }
}

#[test]
fn readall_stalled_snapshot_and_invalid_copy_leave_the_user_clipboard_alone() {
    let mut e = Editor::page();
    e.select(SOURCE, 1, &["application/private"]);
    let now = Instant::now();
    assert!(e.state.read_page(1, now).is_pending());
    let _open = e.writers().pop().unwrap();
    assert_eq!(
        e.state.read_page(1, now + Duration::from_millis(1500)),
        Poll::Ready(None)
    );
    assert!(e.keys().is_empty());
    assert!(current_data_device_selection_userdata(&e.state.seat).is_none());
    assert_eq!(e.state.clipboard_revision, 1);
    assert!(e.state.clipboard_notice.is_none());

    e.state
        .install_clipboard_formats(Arc::from(&b"user"[..]), &[]);
    e.messages();
    assert!(e.state.read_page(1, now).is_pending());
    let serial = e.copy_serial();
    e.select(SOURCE + 1, serial, &["text/plain"]);
    e.writers().pop().unwrap().write_all(&[0xff; 300]).unwrap();
    assert!(e.state.read_page(1, now).is_pending());
    e.state.cancel_read_page();
    e.clipboard_is(2, &[("text/plain", b"user")]);
}
