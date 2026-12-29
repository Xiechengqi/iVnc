//! Only the compositor decides when the seat can replace a paste's selection.
//! A writer reports EOF for one read, even if the client starts another read
//! before the writer gets to run.
use crate::clipboard::paste::{PasteCommand, TRANSFER_TIMEOUT};
use crate::compositor::state::ClientState;
use crate::input::{InputEvent, InputEventData};
use smithay::reexports::{
    calloop::LoopSignal,
    wayland_server::{protocol::wl_surface::WlSurface, Client, Resource},
};
use std::{
    collections::VecDeque,
    sync::{atomic::Ordering, Arc, Mutex, MutexGuard},
    time::{Duration, Instant},
};
use tokio::sync::mpsc;

const COMMIT_DELAY: Duration = Duration::from_millis(5);
const QUIET: Duration = Duration::from_millis(100);
const MAX_WAIT: Duration = Duration::from_secs(1);
const TAIL_BYTES: usize = 64;

enum Trigger {
    Poll,
    TextCommit { matched_revision: Option<u64> },
}

#[derive(Clone, Copy)]
enum OfferKind {
    Plain,
    Rich,
}

/// Only the most recently settled revision can still teach this client.
/// Keep the two counts independent when the offered formats change.
#[derive(Default)]
pub(in crate::compositor) struct PasteHistory {
    counts: [usize; 2],
    last: Option<(u64, OfferKind)>,
}

impl PasteHistory {
    fn for_client(client: &Client) -> MutexGuard<'_, Self> {
        client
            .get_data::<ClientState>()
            .unwrap()
            .paste_reads
            .lock()
            .unwrap()
    }

    fn late_read(&mut self, revision: u64) {
        if let Some((last, kind)) = self.last {
            if last == revision {
                self.counts[kind as usize] += 1;
            }
        }
    }
}

#[derive(Default)]
pub struct PasteGate {
    pending: Option<PendingPaste>,
}

struct PendingPaste {
    command: PasteCommand,
    revision: u64,
    kind: OfferKind,
    focus: WlSurface,
    key_at: Instant,
    reads: Arc<Mutex<Reads>>,
}

#[derive(Default, Clone, Copy)]
struct Reads {
    count: usize,
    in_flight: usize,
    last_eof: Option<Instant>,
    failed: bool,
}

pub(crate) struct PasteRead {
    reads: Arc<Mutex<Reads>>,
    signal: LoopSignal,
}

impl PasteRead {
    pub(super) fn finish(self, delivered: bool, now: Instant) {
        let mut reads = self.reads.lock().unwrap();
        reads.in_flight -= 1;
        if delivered {
            reads.last_eof = Some(now);
        } else {
            reads.failed = true;
        }
        drop(reads);
        self.signal.wakeup();
    }
}

impl PasteGate {
    pub(super) fn begin(
        &mut self,
        command: PasteCommand,
        revision: u64,
        focus: WlSurface,
        key_at: Instant,
    ) {
        let kind = if command.formats.iter().any(|f| f.mime != "text/plain") {
            OfferKind::Rich
        } else {
            OfferKind::Plain
        };
        self.pending = Some(PendingPaste {
            command,
            revision,
            kind,
            focus,
            key_at,
            reads: Default::default(),
        });
    }

    pub fn busy(&self) -> bool {
        self.pending.as_ref().is_some_and(|p| p.command.is_valid())
    }

    /// Leave later events on the channel. PasteStart still reserves its
    /// surface immediately. For IME the commit itself is the reservation.
    pub fn next_input(
        &self,
        deferred: &mut VecDeque<InputEventData>,
        input: &mut mpsc::UnboundedReceiver<InputEventData>,
        now: Instant,
    ) -> Option<InputEventData> {
        let mut event = deferred.pop_front().or_else(|| input.try_recv().ok())?;
        let Some(active) = self.pending.as_ref().filter(|p| p.command.is_valid_at(now)) else {
            return Some(event);
        };
        if event.event_type == InputEvent::TextInput
            && !event.text.is_empty()
            && event.paste.is_none()
        {
            // A change of focus ends the active paste, so its target is the
            // seat's current focus for as long as this gate is closed.
            event.paste = Some(super::ime_paste(
                &event.text,
                event.text_commit.as_ref(),
                Some(active.focus.clone()),
                now,
            ));
        }
        let wait = match event.event_type {
            InputEvent::Clipboard | InputEvent::ClipboardBinary => true,
            InputEvent::Paste | InputEvent::TextInput => {
                // Pass invalid requests through for rejection without holding up input.
                event.paste.as_ref().is_some_and(|p| p.is_valid_at(now))
            }
            _ => false,
        };
        if wait {
            deferred.push_front(event);
            return None;
        }
        Some(event)
    }

    /// Smithay offers the clipboard to the focused client. An old offer can
    /// still be read after settlement, even while another paste is pending.
    pub(crate) fn read(
        &mut self,
        revision: u64,
        focus: Option<&WlSurface>,
        signal: &LoopSignal,
        now: Instant,
    ) -> Option<PasteRead> {
        // A Wayland request may be dispatched before the timer in the same turn.
        if self
            .pending
            .as_ref()
            .is_some_and(|p| now >= p.key_at + MAX_WAIT)
        {
            self.poll(now);
        }
        let Some(pending) = self.pending.as_ref().filter(|p| p.revision == revision) else {
            PasteHistory::for_client(&focus?.client()?).late_read(revision);
            return None;
        };
        let mut reads = pending.reads.lock().unwrap();
        reads.count += 1;
        reads.in_flight += 1;
        Some(PasteRead {
            reads: pending.reads.clone(),
            signal: signal.clone(),
        })
    }

    pub(crate) fn focus(&self) -> Option<&WlSurface> {
        self.pending.as_ref().map(|p| &p.focus)
    }

    pub(crate) fn focus_changed(&mut self, focus: Option<&WlSurface>, now: Instant) {
        if self.focus() != focus {
            self.interrupt("focus_changed", now);
        }
    }

    /// An interrupted paste cannot teach us how many reads the client needs.
    pub(crate) fn interrupt(&mut self, reason: &'static str, now: Instant) {
        if let Some(pending) = self.pending.take() {
            let reads = *pending.reads.lock().unwrap();
            let delivered = reads.last_eof.is_some() && !reads.failed;
            pending.respond(if delivered { "applied" } else { reason }, now);
        }
    }

    /// Compare while handling set_surrounding_text. Only the revision needs
    /// to survive until commit, even if the selection changes in between.
    pub(crate) fn matching_revision(&self, before_cursor: &str) -> Option<u64> {
        let pending = self.pending.as_ref()?;
        let plain = pending.command.plain_text()?;
        // Skip a partial first code point without scanning a large clipboard.
        let tail = &plain[plain.len().saturating_sub(TAIL_BYTES)..];
        let start = tail.iter().position(|b| !(0x80..=0xbf).contains(b))?;
        let tail = std::str::from_utf8(&tail[start..]).ok()?;
        // Textareas normalize line endings to LF, including trailing newlines.
        let matches = if tail.contains('\r') {
            before_cursor.ends_with(&tail.replace("\r\n", "\n").replace('\r', "\n"))
        } else {
            before_cursor.ends_with(tail)
        };
        matches.then_some(pending.revision)
    }

    pub(crate) fn text_commit(
        &mut self,
        focus: &WlSurface,
        matched_revision: Option<u64>,
        now: Instant,
    ) {
        if self.focus() == Some(focus) {
            self.advance(now, Trigger::TextCommit { matched_revision });
        }
    }

    /// Returns the next absolute wakeup. A first read still in progress keeps
    /// the command's own timeout, including the shorter IME and agent limits.
    pub fn poll(&mut self, now: Instant) -> Option<Instant> {
        self.advance(now, Trigger::Poll)
    }

    fn advance(&mut self, now: Instant, trigger: Trigger) -> Option<Instant> {
        let pending = self.pending.as_ref()?;
        if !pending.command.is_valid_at(now) {
            // Internal (id 0) commands own a private reply channel. Closing it
            // silently would turn the agent's timeout into a delivery error.
            if pending.command.id == 0 && pending.command.valid.load(Ordering::Acquire) {
                pending.command.respond("timeout", None);
            }
            self.pending = None;
            return None;
        }
        let Some(client) = pending.focus.client() else {
            self.interrupt("focus_changed", now);
            return None;
        };
        let reads = *pending.reads.lock().unwrap();
        if reads.failed {
            self.pending.take().unwrap().respond("delivery_failed", now);
            return None;
        }
        let expires = pending.command.started + TRANSFER_TIMEOUT;
        let limit = pending.key_at + MAX_WAIT;
        if reads.count == 0 {
            if now < limit {
                return Some(limit.min(expires));
            }
            // Leave the selection installed for applications that read later.
            self.pending.take().unwrap().respond("unread", now);
            return None;
        }
        let Some(last) = reads.last_eof else {
            return Some(expires);
        };
        let mut history = PasteHistory::for_client(&client);
        let expected = &mut history.counts[pending.kind as usize];
        let enough = reads.in_flight == 0 && reads.count >= (*expected).max(1);
        let committed = match trigger {
            Trigger::Poll => false,
            Trigger::TextCommit { matched_revision } => {
                // A new client's second read may still be coming. Keep the
                // original timing rules for its first single-read sample.
                let inserted = matched_revision == Some(pending.revision)
                    && (*expected != 0 || reads.count > 1);
                now >= last + COMMIT_DELAY || (inserted && now >= last)
            }
        };
        let quiet = last + QUIET;
        if now >= limit {
            // Forget a high outlier instead of forcing every later paste to
            // hit the limit. Never learn from a partial set of reads.
            *expected = 0;
            history.last = None;
        } else if enough && (now >= quiet || committed) {
            *expected = reads.count;
            history.last = Some((pending.revision, pending.kind));
        } else {
            let deadline = if enough { quiet.min(limit) } else { limit };
            return Some(deadline.min(expires));
        }
        self.pending.take().unwrap().respond("applied", now);
        None
    }
}

impl PendingPaste {
    fn respond(self, status: &str, now: Instant) {
        if self.command.is_valid_at(now) {
            log::debug!(
                "Clipboard revision {} status={} request={}",
                self.revision,
                status,
                self.command.id
            );
            self.command.respond(status, Some(self.revision));
        }
    }
}
