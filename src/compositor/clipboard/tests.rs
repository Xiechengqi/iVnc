use super::*;
use crate::{
    clipboard::paste::TRANSFER_TIMEOUT,
    compositor::{state::ClientState, text_input::InputState},
    input::{InputEvent, InputEventData},
};
use smithay::reexports::{
    calloop::EventLoop,
    wayland_server::{Client, DataInit, Dispatch, Display, DisplayHandle},
};
use std::{
    collections::VecDeque,
    os::{fd::FromRawFd, unix::net::UnixStream},
    sync::atomic::{AtomicBool, Ordering},
};
use tokio::{io::AsyncReadExt, sync::mpsc};

// Real connection and surface identities, without a listening socket or a
// running desktop. All settle decisions use explicit times from this fixture.
struct TestDisplay;
impl Dispatch<WlSurface, ()> for TestDisplay {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &WlSurface,
        _: <WlSurface as Resource>::Request,
        _: &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
        unreachable!()
    }
}

fn connect(display: &Display<TestDisplay>) -> (UnixStream, WlSurface) {
    let (server, peer) = UnixStream::pair().unwrap();
    let mut handle = display.handle();
    let client = handle
        .insert_client(server, Arc::new(ClientState::default()))
        .unwrap();
    let surface = client
        .create_resource::<WlSurface, _, TestDisplay>(&handle, 1, ())
        .unwrap();
    (peer, surface)
}

struct Seat {
    display: Display<TestDisplay>,
    peer: UnixStream,
    focus: WlSurface,
    events: EventLoop<'static, ()>,
    gate: PasteGate,
    editor: InputState,
    base: Instant,
    reply: mpsc::UnboundedSender<String>,
    replies: mpsc::UnboundedReceiver<String>,
}

impl Seat {
    fn new() -> Self {
        let display = Display::new().unwrap();
        let (peer, focus) = connect(&display);
        let (reply, replies) = mpsc::unbounded_channel();
        let gate = PasteGate::default();
        let mut editor = InputState::default();
        editor.enable();
        editor.set_surrounding_text("", 0, 0, &gate);
        editor.commit();
        Self {
            display,
            peer,
            focus,
            events: EventLoop::try_new().unwrap(),
            gate,
            editor,
            base: Instant::now(),
            reply,
            replies,
        }
    }

    fn at(&self, ms: u64) -> Instant {
        self.base + Duration::from_millis(ms)
    }

    fn command(&self, id: u64, text: &str) -> PasteCommand {
        PasteCommand {
            id,
            text: Arc::from(text.as_bytes()),
            formats: Vec::new(),
            shortcut: Shortcut::CtrlV,
            target: None,
            focus: Arc::new(Mutex::new(Some(self.focus.clone()))),
            valid: Arc::new(AtomicBool::new(true)),
            started: self.base,
            reply: self.reply.clone(),
            text_commit: None,
        }
    }

    fn begin(&mut self, command: PasteCommand, ms: u64) {
        assert!(!self.gate.busy());
        let revision = command.id;
        self.gate
            .begin(command, revision, self.focus.clone(), self.at(ms));
    }

    fn start_read(&mut self, revision: u64, ms: u64) -> Option<gate::PasteRead> {
        self.gate.read(
            revision,
            Some(&self.focus),
            &self.events.get_signal(),
            self.at(ms),
        )
    }

    fn read(&mut self, revision: u64, ms: u64) {
        self.start_read(revision, ms)
            .unwrap()
            .finish(true, self.at(ms));
    }

    fn surrounding(&mut self, text: &str) {
        self.editor
            .set_surrounding_text(text, text.len() as i32, text.len() as i32, &self.gate);
    }

    fn commit(&mut self, ms: u64) {
        let matched = self.editor.commit();
        self.gate.text_commit(&self.focus, matched, self.at(ms));
    }

    fn expect(&mut self, id: u64, status: &str) {
        self.expect_revision(id, status, id);
    }

    fn expect_revision(&mut self, id: u64, status: &str, revision: u64) {
        assert!(!self.gate.busy());
        let reply = self.replies.try_recv().unwrap();
        let ack: serde_json::Value =
            serde_json::from_str(reply.strip_prefix("paste_ack,").unwrap()).unwrap();
        assert_eq!(
            ack,
            serde_json::json!({"id":id, "status":status, "revision":revision})
        );
        assert!(self.replies.try_recv().is_err());
    }
}

#[test]
fn insertion_before_the_cursor_settles_in_two_ms_even_for_repeated_text() {
    let mut seat = Seat::new();
    seat.surrounding("后");
    seat.commit(0);
    for (id, prefix) in [(1, "你好🙂"), (2, "你好🙂你好🙂")] {
        let start = id * 10;
        seat.begin(seat.command(id, "你好🙂"), start);
        seat.read(id, start + 1);
        seat.read(id, start + 2);
        seat.editor.set_surrounding_text(
            &format!("{prefix}后"),
            prefix.len() as i32,
            prefix.len() as i32,
            &seat.gate,
        );
        assert!(seat.replies.try_recv().is_err());
        seat.commit(start + 4);
        seat.expect(id, "applied");
    }
}

#[test]
fn matches_need_the_learned_count_and_every_eof_on_that_commit() {
    let mut seat = Seat::new();
    seat.begin(seat.command(1, "A"), 0);
    seat.read(1, 0);
    let unfinished = seat.start_read(1, 1).unwrap();
    seat.surrounding("A");
    seat.commit(2);
    assert!(seat.gate.busy());
    unfinished.finish(true, seat.at(3));
    assert_eq!(seat.gate.poll(seat.at(4)), Some(seat.at(103)));
    seat.surrounding("A");
    seat.commit(5); // replaying the same state after EOF cannot prove an edit
    assert!(seat.gate.busy());
    seat.commit(8);
    seat.expect(1, "applied");

    seat.begin(seat.command(2, "B"), 10);
    seat.read(2, 10);
    seat.surrounding("AB");
    seat.commit(12);
    assert_eq!(seat.gate.poll(seat.at(110)), Some(seat.at(1010)));
    seat.read(2, 140);
    assert_eq!(seat.gate.poll(seat.at(142)), Some(seat.at(240)));
    seat.commit(145);
    seat.expect(2, "applied");
}

#[test]
fn unchanged_surrounding_cursor_updates_and_earlier_typing_keep_the_commit_delay() {
    let mut seat = Seat::new();
    seat.surrounding("A");
    seat.commit(0);
    seat.begin(seat.command(1, "A"), 1);
    seat.read(1, 1);
    seat.read(1, 2);
    seat.commit(4); // no surrounding update
    seat.surrounding("A");
    seat.commit(4);
    seat.surrounding("AA");
    seat.surrounding("Ax"); // only the last request in this commit counts
    seat.commit(4);
    assert_eq!(seat.gate.poll(seat.at(6)), Some(seat.at(102)));
    seat.commit(7);
    seat.expect(1, "applied");

    seat.begin(seat.command(2, "A"), 10);
    seat.read(2, 10);
    seat.read(2, 11);
    seat.editor.set_surrounding_text("Ax", 1, 1, &seat.gate); // cursor moved, text unchanged
    seat.commit(13);
    for cursor in [-1, 2, 99] {
        // negative, inside a code point, past the end
        seat.editor
            .set_surrounding_text("A🙂", cursor, cursor, &seat.gate);
        seat.commit(13);
    }
    assert!(seat.gate.busy());
    seat.surrounding("AxA");
    seat.commit(14);
    seat.expect(2, "applied");
}

#[test]
fn a_buffered_match_cannot_confirm_a_later_paste_of_the_same_text() {
    let mut seat = Seat::new();
    seat.begin(seat.command(1, "A"), 0);
    seat.read(1, 0);
    seat.surrounding("A");
    seat.gate.poll(seat.at(100));
    seat.expect(1, "applied");
    seat.begin(seat.command(2, "A"), 110);
    seat.read(2, 110);
    seat.commit(112);
    assert!(seat.gate.busy());
    seat.surrounding("AA");
    seat.commit(113);
    seat.expect(2, "applied"); // a learned single-read client
}

#[test]
fn matches_only_a_nonempty_plain_text_tail_with_textarea_line_endings() {
    let suffix = "界".repeat(21); // 63 bytes, so the 64-byte cut splits the emoji
    let long = format!("{}🙂{suffix}", "a".repeat(150));
    for (paste, inserted) in [
        (long.as_str(), suffix.as_str()),
        ("one\r\ntwo\r\n", "one\ntwo\n"),
        ("a\rb\n\n", "a\nb\n\n"),
        ("\n", "\n"),
    ] {
        let mut seat = Seat::new();
        seat.begin(seat.command(1, paste), 0);
        assert_eq!(seat.gate.matching_revision(inserted), Some(1));
        let mut truncated = inserted.to_owned();
        truncated.pop();
        assert_eq!(seat.gate.matching_revision(&truncated), None);
    }

    let mut seat = Seat::new();
    seat.begin(seat.command(1, ""), 0);
    assert_eq!(seat.gate.matching_revision("anything"), None);
    let mut seat = Seat::new();
    let mut rich = seat.command(2, "<b>A</b>");
    rich.formats.push(FormatSpec {
        mime: "text/html".into(),
        size: 8,
    });
    seat.begin(rich.clone(), 0);
    seat.read(2, 1);
    seat.read(2, 2);
    seat.surrounding("<b>A</b>");
    seat.commit(4);
    assert!(seat.gate.busy());
    seat.commit(7);
    seat.expect(2, "applied");
    rich.id = 3;
    rich.text = Arc::from(&b"<b>A</b>A"[..]);
    rich.formats.push(FormatSpec {
        mime: "text/plain".into(),
        size: 1,
    });
    seat.begin(rich, 10);
    assert_eq!(seat.gate.matching_revision("A"), Some(3));
}

#[test]
fn busy_first_paste_teaches_the_second_read_even_after_the_quiet_period() {
    let mut seat = Seat::new();
    seat.begin(seat.command(1, "A"), 0);
    seat.read(1, 0);
    seat.surrounding("A");
    seat.commit(2);
    assert_eq!(seat.gate.poll(seat.at(99)), Some(seat.at(100)));
    assert_eq!(seat.gate.poll(seat.at(100)), None);
    seat.expect(1, "applied");
    assert!(seat.start_read(1, 130).is_none());

    seat.begin(seat.command(2, "B"), 200);
    seat.read(2, 200);
    seat.commit(210);
    assert_eq!(seat.gate.poll(seat.at(300)), Some(seat.at(1200)));
    assert!(seat.replies.try_recv().is_err());
    seat.read(2, 330);
    seat.surrounding("AB");
    seat.commit(332);
    seat.expect(2, "applied");

    // A stale offer must no longer influence this client's next paste.
    assert!(seat.start_read(1, 340).is_none());
    seat.begin(seat.command(3, "C"), 350);
    seat.read(3, 351);
    seat.read(3, 352);
    seat.commit(360);
    seat.expect(3, "applied");
}

#[test]
fn only_the_pasting_client_learns_from_its_last_revision_while_the_next_paste_waits() {
    let mut seat = Seat::new();
    seat.begin(seat.command(1, "A"), 0);
    seat.read(1, 0);
    seat.commit(10);
    seat.expect(1, "applied");

    let (_peer, other) = connect(&seat.display);
    assert!(seat
        .gate
        .read(1, Some(&other), &seat.events.get_signal(), seat.at(15))
        .is_none());
    seat.begin(seat.command(2, "B"), 20);
    seat.read(2, 20);
    assert_eq!(seat.gate.poll(seat.at(21)), Some(seat.at(120)));
    assert!(seat.start_read(1, 30).is_none());
    assert_eq!(seat.gate.poll(seat.at(120)), Some(seat.at(1020)));
    seat.read(2, 130);
    seat.commit(135);
    seat.expect(2, "applied");
}

#[test]
fn rich_and_text_only_offers_learn_separate_read_counts() {
    let mut seat = Seat::new();
    let mut rich = seat.command(1, "A<b>A</b>");
    rich.formats = vec![
        FormatSpec {
            mime: "text/plain".into(),
            size: 1,
        },
        FormatSpec {
            mime: "text/html".into(),
            size: 8,
        },
    ];
    seat.begin(rich, 0);
    for ms in 1..=4 {
        seat.read(1, ms);
    }
    seat.commit(10);
    seat.expect(1, "applied");

    let mut plain = seat.command(2, "B");
    plain.formats.push(FormatSpec {
        mime: "text/plain".into(),
        size: 1,
    });
    seat.begin(plain, 20);
    seat.read(2, 21);
    seat.read(2, 22);
    seat.commit(30);
    seat.expect(2, "applied");

    // PNG and HTML share the same rich history. Hitting the limit for
    // one kind must leave the other kind's count intact.
    let mut image = seat.command(3, "");
    image.text = Arc::from(&b"\x89PNG\r\n\x1a\n"[..]);
    image.formats.push(FormatSpec {
        mime: "image/png".into(),
        size: 8,
    });
    seat.begin(image, 40);
    for ms in 41..=43 {
        seat.read(3, ms);
    }
    seat.commit(50);
    assert_eq!(seat.gate.poll(seat.at(143)), Some(seat.at(1040)));
    assert_eq!(seat.gate.poll(seat.at(1040)), None);
    seat.expect(3, "applied");
    seat.begin(seat.command(4, "C"), 1050);
    seat.read(4, 1051);
    seat.commit(1060);
    assert_eq!(seat.gate.poll(seat.at(1151)), Some(seat.at(2050)));
    seat.read(4, 1180);
    seat.commit(1185);
    seat.expect(4, "applied");
}

#[test]
fn early_commit_cannot_finish_a_paste_and_late_second_read_is_required_next_time() {
    let mut seat = Seat::new();
    seat.begin(seat.command(1, "A"), 0);
    seat.read(1, 1);
    seat.commit(2);
    seat.read(1, 4);
    seat.commit(8);
    // Reaching 5 ms does not retroactively qualify an earlier commit.
    assert_eq!(seat.gate.poll(seat.at(10)), Some(seat.at(104)));
    assert!(seat.replies.try_recv().is_err());
    seat.commit(18);
    seat.expect(1, "applied");

    // Another surface on the same connection inherits the read count.
    seat.focus = seat
        .focus
        .client()
        .unwrap()
        .create_resource::<WlSurface, _, TestDisplay>(&seat.display.handle(), 1, ())
        .unwrap();
    seat.begin(seat.command(2, "B"), 20);
    seat.read(2, 21);
    seat.commit(30);
    assert_eq!(seat.gate.poll(seat.at(270)), Some(seat.at(1020)));
    assert!(seat.replies.try_recv().is_err());
    seat.read(2, 290);
    seat.commit(295);
    seat.expect(2, "applied");
}

#[test]
fn without_text_input_every_pipe_must_finish_and_restart_the_quiet_period() {
    let mut seat = Seat::new();
    seat.begin(seat.command(1, "A"), 0);
    let slow = seat.start_read(1, 0).unwrap();
    seat.read(1, 1);
    seat.commit(15);
    assert_eq!(seat.gate.poll(seat.at(101)), Some(seat.at(1000)));
    slow.finish(true, seat.at(110));
    seat.read(1, 180);
    assert_eq!(seat.gate.poll(seat.at(279)), Some(seat.at(280)));
    assert!(seat.replies.try_recv().is_err());
    assert_eq!(seat.gate.poll(seat.at(280)), None);
    seat.expect(1, "applied");
}

#[test]
fn ignored_after_delivery_is_bounded_from_the_key_and_does_not_poison_history() {
    let mut seat = Seat::new();
    seat.begin(seat.command(1, "A"), 0);
    for ms in 1..=3 {
        seat.read(1, ms);
    }
    seat.commit(10);
    seat.expect(1, "applied");
    seat.begin(seat.command(2, "B"), 100);
    seat.read(2, 400);
    let late = seat.start_read(2, 401).unwrap();
    assert_eq!(seat.gate.poll(seat.at(1099)), Some(seat.at(1100)));
    assert_eq!(seat.gate.poll(seat.at(1100)), None);
    seat.expect(2, "applied");

    seat.begin(seat.command(3, "C"), 1120);
    late.finish(false, seat.at(1121));
    assert!(seat.start_read(2, 1121).is_none());
    seat.read(3, 1122);
    seat.commit(1127);
    seat.expect(3, "applied");
}

#[test]
fn unread_releases_the_queue_one_second_after_the_key_and_keeps_the_offer_readable() {
    let mut seat = Seat::new();
    let (tx, mut input) = mpsc::unbounded_channel();
    let mut deferred = VecDeque::new();
    let first = seat.command(1, "A");
    let snapshot = Snapshot {
        bytes: first.text.clone(),
        revision: 42,
        formats: Default::default(),
    };
    seat.gate.begin(first, 42, seat.focus.clone(), seat.at(50));
    tx.send(event(InputEvent::Paste, "", Some(seat.command(2, "B"))))
        .unwrap();
    tx.send(event(InputEvent::Keyboard, "", None)).unwrap();
    seat.commit(100);
    assert_eq!(seat.gate.poll(seat.at(1049)), Some(seat.at(1050)));
    assert!(seat
        .gate
        .next_input(&mut deferred, &mut input, seat.at(1049))
        .is_none());
    assert!(seat.replies.try_recv().is_err());
    assert_eq!(seat.gate.poll(seat.at(1050)), None);
    seat.expect_revision(1, "unread", 42);

    let (mut reader, writer) = UnixStream::pair().unwrap();
    reader
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let receipt = seat.start_read(42, 1060);
    assert!(receipt.is_none());
    send_snapshot(writer.into(), snapshot, receipt);
    let mut bytes = Vec::new();
    reader.read_to_end(&mut bytes).unwrap();
    assert_eq!(bytes, b"A");
    assert!(seat.start_read(42, 1061).is_none());

    let mut next = || {
        seat.gate
            .next_input(&mut deferred, &mut input, seat.at(1070))
            .unwrap()
    };
    let second = next().paste.unwrap();
    assert_eq!(next().event_type, InputEvent::Keyboard);
    seat.begin(second, 1070);
    seat.read(2, 1071);
    seat.commit(1076);
    seat.expect(2, "applied");
}

#[test]
fn unread_agent_paste_reports_its_revision_even_if_a_late_read_beats_the_timer() {
    use crate::compositor::agent_seat::AGENT_PASTE_TIMEOUT;
    let mut seat = Seat::new();
    let mut command = seat.command(0, "A");
    command.started -= TRANSFER_TIMEOUT - AGENT_PASTE_TIMEOUT;
    seat.gate.begin(command, 7, seat.focus.clone(), seat.base);
    assert_eq!(seat.gate.poll(seat.base), Some(seat.at(1000)));
    assert!(seat.start_read(7, 1001).is_none());
    seat.expect_revision(0, "unread", 7);
}

#[test]
fn unfinished_first_read_keeps_original_expiry_and_failed_writes_never_apply() {
    let mut seat = Seat::new();
    seat.begin(seat.command(1, "A"), 0);
    let _unfinished = seat.start_read(1, 999).unwrap();
    let expires = seat.base + TRANSFER_TIMEOUT;
    assert_eq!(seat.gate.poll(seat.at(1000)), Some(expires));
    seat.commit(2000);
    assert_eq!(seat.gate.poll(expires), None);
    assert!(!seat.gate.busy());
    assert!(seat.replies.try_recv().is_err());

    seat.begin(seat.command(2, "B"), 0);
    seat.start_read(2, 1).unwrap().finish(false, seat.at(1));
    seat.gate.poll(seat.at(1));
    seat.expect(2, "delivery_failed");
}

#[test]
fn undelivered_agent_paste_times_out_on_its_private_channel() {
    use crate::compositor::agent_seat::AGENT_PASTE_TIMEOUT;
    let mut seat = Seat::new();
    let mut command = seat.command(0, "A");
    command.started -= TRANSFER_TIMEOUT - AGENT_PASTE_TIMEOUT;
    seat.gate.begin(command, 1, seat.focus.clone(), seat.base);
    let _unfinished = seat.start_read(1, 1).unwrap();
    let expires = seat.base + AGENT_PASTE_TIMEOUT;
    assert_eq!(seat.gate.poll(seat.at(1000)), Some(expires));
    assert!(seat.replies.try_recv().is_err());
    assert_eq!(seat.gate.poll(expires), None);
    let reply = seat.replies.try_recv().unwrap();
    let ack: serde_json::Value =
        serde_json::from_str(reply.strip_prefix("paste_ack,").unwrap()).unwrap();
    assert_eq!(ack["status"], "timeout");
}

#[test]
fn client_disconnect_releases_the_wait_and_a_new_connection_starts_with_one_read() {
    let mut seat = Seat::new();
    seat.begin(seat.command(1, "A"), 0);
    seat.read(1, 1);
    seat.read(1, 2);
    seat.commit(10);
    seat.expect(1, "applied");
    seat.begin(seat.command(2, "B"), 20);
    seat.read(2, 21);
    seat.peer.shutdown(std::net::Shutdown::Both).unwrap();
    seat.display.dispatch_clients(&mut TestDisplay).unwrap();
    assert_eq!(seat.gate.poll(seat.at(22)), None);
    seat.expect(2, "applied");

    (seat.peer, seat.focus) = connect(&seat.display);
    seat.begin(seat.command(3, "C"), 23);
    seat.read(3, 24);
    seat.commit(29);
    seat.expect(3, "applied");
}

#[test]
fn only_focused_commits_count_and_focus_or_selection_changes_end_the_wait() {
    let mut seat = Seat::new();
    let (_peer, other) = connect(&seat.display);
    seat.begin(seat.command(1, "A"), 0);
    seat.read(1, 1);
    seat.read(1, 2);
    seat.gate.text_commit(&other, None, seat.at(12));
    seat.gate.focus_changed(Some(&seat.focus), seat.at(13));
    assert!(seat.gate.busy());
    assert!(seat.replies.try_recv().is_err());
    seat.gate.focus_changed(Some(&other), seat.at(14));
    seat.expect(1, "applied");
    seat.begin(seat.command(2, "B"), 15);
    seat.read(2, 16);
    seat.commit(21);
    seat.expect(2, "applied"); // interruption did not teach two reads
    seat.begin(seat.command(3, "C"), 22);
    seat.read(3, 23);
    seat.gate.interrupt("delivery_failed", seat.at(24));
    seat.expect(3, "applied");
    seat.begin(seat.command(4, "D"), 25);
    seat.gate.focus_changed(None, seat.at(26));
    seat.expect(4, "focus_changed");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn old_offers_keep_their_bytes_and_large_writes_do_not_block() {
    let mut fds = [-1; 2];
    assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
    let read = unsafe { OwnedFd::from_raw_fd(fds[0]) };
    let write = unsafe { OwnedFd::from_raw_fd(fds[1]) };
    let old: Arc<[u8]> = vec![b'A'; 512 * 1024].into();
    let mut current = old.clone();
    let mut seat = Seat::new();
    let mut command = seat.command(1, "A");
    command.text = old.clone();
    seat.begin(command, 0);
    let receipt = seat.start_read(1, 0);
    let snapshot = Snapshot {
        bytes: current.clone(),
        revision: 1,
        formats: Default::default(),
    };
    let (returned, result) = std::sync::mpsc::channel();
    let thread = std::thread::spawn(move || {
        send_snapshot(write, snapshot, receipt);
        returned.send(()).unwrap();
    });
    result.recv_timeout(Duration::from_secs(2)).unwrap();
    thread.join().unwrap();
    assert!(
        seat.replies.try_recv().is_err(),
        "ack must wait for data delivery"
    );
    current = Arc::from(&b"B"[..]);
    assert_eq!(&*current, b"B");
    // A pipe has far less capacity than this payload; a synchronous writer
    // would prevent us from ever reaching the read below.
    let mut reader = tokio::fs::File::from_std(std::fs::File::from(read));
    let mut output = Vec::new();
    tokio::time::timeout(Duration::from_secs(3), reader.read_to_end(&mut output))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(output.as_slice(), old.as_ref());
    // The writer wakes calloop even without another Wayland request.
    use smithay::reexports::calloop::timer::Timer;
    seat.events
        .handle()
        .insert_source(Timer::from_duration(Duration::from_secs(2)), |_, _, _| {
            panic!("writer did not wake the compositor")
        })
        .unwrap();
    seat.events.dispatch(None, &mut ()).unwrap();
    assert!(seat.replies.try_recv().is_err());
    seat.gate.poll(Instant::now() + Duration::from_millis(100));
    seat.expect(1, "applied");
}

fn event(event_type: InputEvent, text: &str, paste: Option<PasteCommand>) -> InputEventData {
    InputEventData {
        event_type,
        text: text.into(),
        paste,
        ..Default::default()
    }
}

#[test]
fn second_paste_clipboard_and_ime_keep_their_content_and_order_ahead_of_keys_and_motion() {
    let mut seat = Seat::new();
    let (tx, mut input) = mpsc::unbounded_channel();
    let mut deferred = VecDeque::new();
    seat.begin(seat.command(1, "A"), 0);
    seat.read(1, 1);
    let second = seat.command(2, "B");
    for ev in [
        event(InputEvent::PasteStart, "", Some(second.clone())),
        event(InputEvent::Paste, "", Some(second.clone())),
        event(InputEvent::Clipboard, "Qw==", None),
        InputEventData {
            mime_type: "text/html".into(),
            ..event(InputEvent::ClipboardBinary, "PGI+RDwvYj4=", None)
        },
        event(InputEvent::TextInput, "拼音", None),
        event(InputEvent::Keyboard, "", None),
        event(InputEvent::MouseMove, "", None),
    ] {
        tx.send(ev).unwrap();
    }
    let mut next = |seat: &Seat, ms| seat.gate.next_input(&mut deferred, &mut input, seat.at(ms));

    assert_eq!(next(&seat, 2).unwrap().event_type, InputEvent::PasteStart);
    assert!(next(&seat, 2).is_none());
    seat.commit(10);
    seat.expect(1, "applied");
    let b = next(&seat, 10).unwrap().paste.unwrap();
    assert_eq!(b.text.as_ref(), b"B");
    assert!(Arc::ptr_eq(&b.valid, &second.valid));
    assert!(Arc::ptr_eq(&b.focus, &second.focus));
    seat.begin(b, 10);
    seat.read(2, 11);
    assert!(next(&seat, 12).is_none());
    seat.commit(20);
    seat.expect(2, "applied");
    let text = next(&seat, 20).unwrap();
    assert_eq!(text.event_type, InputEvent::Clipboard);
    assert_eq!(text.text, "Qw==");
    let binary = next(&seat, 20).unwrap();
    assert_eq!(binary.event_type, InputEvent::ClipboardBinary);
    assert_eq!(binary.mime_type, "text/html");
    assert_eq!(binary.text, "PGI+RDwvYj4=");
    let ime = next(&seat, 20).unwrap();
    assert_eq!(ime.event_type, InputEvent::TextInput);
    assert_eq!(ime.text, "拼音");
    let command = ime_paste(&ime.text, None, Some(seat.focus.clone()), seat.at(20));
    assert_eq!(command.text.as_ref(), ime.text.as_bytes());
    seat.gate.begin(command, 3, seat.focus.clone(), seat.at(20));
    seat.read(3, 21);
    assert_eq!(seat.gate.poll(seat.at(121)), None);
    assert_eq!(next(&seat, 121).unwrap().event_type, InputEvent::Keyboard);
    assert_eq!(next(&seat, 121).unwrap().event_type, InputEvent::MouseMove);
    assert!(next(&seat, 121).is_none());
}

#[test]
fn deferred_ime_keeps_its_surface_timeout_and_own_receipt_until_settled() {
    use crate::input::{
        human::{HumanInput, HumanInputSender},
        text_commit::TextCommitReceiver,
    };
    let mut seat = Seat::new();
    let (tx, mut input) = mpsc::unbounded_channel();
    let (reply, mut receipts) = mpsc::unbounded_channel();
    let mut receiver = TextCommitReceiver::new(
        HumanInputSender::new(tx, Arc::new(HumanInput::new(seat.base))),
        reply,
    );
    let mut deferred = VecDeque::new();
    seat.begin(seat.command(1, "A"), 0);
    seat.read(1, 1);
    receiver.handle(&format!(
        "ti,{}",
        serde_json::json!({"type":"commit","id":1,"focus":uuid::Uuid::new_v4().to_string(), "text":"你好"})
    ));
    assert!(seat
        .gate
        .next_input(&mut deferred, &mut input, seat.at(2))
        .is_none());
    seat.commit(10);
    seat.expect(1, "applied");
    let event = seat
        .gate
        .next_input(&mut deferred, &mut input, seat.at(10))
        .unwrap();
    let command = event.paste.unwrap();
    let commit = event.text_commit.unwrap();
    assert_eq!(command.text.as_ref(), "你好".as_bytes());
    assert_eq!(command.focus.lock().unwrap().as_ref(), Some(&seat.focus));
    assert!(Arc::ptr_eq(&command.valid, &commit.valid));
    assert_eq!(
        command.started + TRANSFER_TIMEOUT,
        commit.started + IME_TIMEOUT
    );
    seat.gate.begin(command, 2, seat.focus.clone(), seat.at(11));
    seat.read(2, 12);
    assert!(receipts.try_recv().is_err());
    assert_eq!(seat.gate.poll(seat.at(112)), None);
    let reply: serde_json::Value = serde_json::from_str(&receipts.try_recv().unwrap()).unwrap();
    assert_eq!(
        reply["data"],
        serde_json::json!({"id":1,"status":"applied"})
    );
    assert!(seat.replies.try_recv().is_err());
}

#[test]
fn unread_ime_fallback_releases_input_with_the_existing_timeout_error() {
    use crate::input::{
        human::{HumanInput, HumanInputSender},
        text_commit::TextCommitReceiver,
    };
    let mut seat = Seat::new();
    let (tx, mut input) = mpsc::unbounded_channel();
    let (reply, mut receipts) = mpsc::unbounded_channel();
    let mut receiver = TextCommitReceiver::new(
        HumanInputSender::new(tx, Arc::new(HumanInput::new(seat.base))),
        reply,
    );
    receiver.handle(&format!(
        "ti,{}",
        serde_json::json!({"type":"commit","id":1,"focus":uuid::Uuid::new_v4().to_string(), "text":"你好"})
    ));
    let event = input.try_recv().unwrap();
    let commit = event.text_commit.unwrap();
    let command = ime_paste(
        &event.text,
        Some(&commit),
        Some(seat.focus.clone()),
        seat.base,
    );
    seat.begin(command, 0);
    assert_eq!(seat.gate.poll(seat.at(999)), Some(seat.at(1000)));
    assert!(receipts.try_recv().is_err());
    assert_eq!(seat.gate.poll(seat.at(1000)), None);
    assert!(!seat.gate.busy());
    let reply: serde_json::Value = serde_json::from_str(&receipts.try_recv().unwrap()).unwrap();
    assert_eq!(
        reply["data"],
        serde_json::json!({"id":1,"status":"timeout"})
    );
    assert!(!commit.is_valid());
    assert!(seat.replies.try_recv().is_err());
}

#[test]
fn cancelled_and_expired_commands_never_hold_the_queue() {
    let mut seat = Seat::new();
    let (tx, mut input) = mpsc::unbounded_channel();
    let mut deferred = VecDeque::new();
    let first = seat.command(1, "A");
    seat.begin(first.clone(), 0);
    seat.read(1, 1);
    let second = seat.command(2, "B");
    let mut expired = seat.command(3, "C");
    expired.started = seat.at(5) - TRANSFER_TIMEOUT;
    tx.send(event(InputEvent::Paste, "", Some(second.clone())))
        .unwrap();
    tx.send(event(InputEvent::Paste, "", Some(expired)))
        .unwrap();
    tx.send(event(InputEvent::Keyboard, "", None)).unwrap();
    tx.send(event(InputEvent::Clipboard, "RA==", None)).unwrap();
    let mut next = |seat: &Seat, ms| seat.gate.next_input(&mut deferred, &mut input, seat.at(ms));
    assert!(next(&seat, 2).is_none());
    second.valid.store(false, Ordering::Release);
    assert!(!next(&seat, 3)
        .unwrap()
        .paste
        .unwrap()
        .is_valid_at(seat.at(3)));
    assert!(next(&seat, 4).is_none());
    assert!(!next(&seat, 5)
        .unwrap()
        .paste
        .unwrap()
        .is_valid_at(seat.at(5)));
    assert_eq!(next(&seat, 5).unwrap().event_type, InputEvent::Keyboard);
    assert!(next(&seat, 5).is_none());
    first.valid.store(false, Ordering::Release);
    assert_eq!(seat.gate.poll(seat.at(6)), None);
    assert_eq!(next(&seat, 6).unwrap().text, "RA==");
    seat.commit(20);
    assert!(seat.replies.try_recv().is_err());
}
