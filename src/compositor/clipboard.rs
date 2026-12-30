//! Selection snapshots and ordered paste injection on the compositor thread.
use super::Compositor;
use crate::{
    clipboard::paste::{FormatSpec, PasteCommand, Shortcut, TRANSFER_TIMEOUT},
    input::text_commit::{TextCommit, TIMEOUT as IME_TIMEOUT},
};
use smithay::{
    backend::input::KeyState,
    input::keyboard::{FilterResult, Keycode},
    reexports::wayland_server::{protocol::wl_surface::WlSurface, Resource},
    utils::SERIAL_COUNTER,
    wayland::selection::data_device::set_data_device_selection,
};
use std::{
    io::{Read, Write},
    os::fd::{AsRawFd, OwnedFd},
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};

mod gate;
mod page;
pub use gate::PasteGate;
pub(super) use gate::PasteHistory;
pub(super) use page::PageReader;

type ClipboardContents = Vec<(String, Vec<u8>)>;

#[derive(Clone, Debug)]
pub struct Snapshot {
    pub bytes: Arc<[u8]>,
    pub revision: u64,
    formats: Arc<std::collections::BTreeMap<String, Arc<[u8]>>>,
}

impl Snapshot {
    pub fn for_mime(&self, mime: &str) -> Option<Self> {
        let bytes = self.formats.get(mime)?.clone();
        Some(Self {
            bytes,
            ..self.clone()
        })
    }
}

/// A deferred IME commit keeps the same target and two-second lifetime,
/// whether it ultimately uses text-input or a clipboard shortcut.
fn ime_paste(
    text: &str,
    commit: Option<&TextCommit>,
    focus: Option<WlSurface>,
    now: Instant,
) -> PasteCommand {
    let (reply, _) = tokio::sync::mpsc::unbounded_channel();
    PasteCommand {
        id: commit.map_or(0, |c| c.id),
        text: Arc::from(text.as_bytes()),
        formats: Vec::new(),
        shortcut: Shortcut::CtrlV,
        target: None,
        focus: Arc::new(Mutex::new(focus)),
        valid: commit
            .map(|c| c.valid.clone())
            .unwrap_or_else(|| Arc::new(std::sync::atomic::AtomicBool::new(true))),
        started: commit.map_or(now, |c| c.started) - (TRANSFER_TIMEOUT - IME_TIMEOUT),
        reply,
        text_commit: commit.cloned(),
    }
}

impl Compositor {
    /// A command at the front can expire before the paste it is waiting for.
    /// Once unblocked, service the queue without waiting another frame.
    pub fn next_input_wakeup(&mut self, now: Instant) -> Option<Instant> {
        let deadline = self
            .clipboard_paste
            .poll(now)
            .or_else(|| self.page_read_wakeup(now));
        if self.ime_paste_pending {
            return Some(deadline.unwrap_or(now));
        }
        let Some(event) = self.deferred_input.front() else {
            return deadline;
        };
        let until = deadline.unwrap_or(now);
        Some(match &event.paste {
            Some(command) if !command.is_valid_at(now) => now,
            Some(command) => until.min(command.started + TRANSFER_TIMEOUT),
            None => until,
        })
    }

    /// Prefer the enabled editor protocol. Older clients use the same fenced,
    /// immutable offer as browser pastes, and subsequent input waits for it to settle.
    pub fn inject_committed_text(
        &mut self,
        text: &str,
        pending: Option<PasteCommand>,
        commit: Option<&TextCommit>,
    ) {
        let focus = self.seat.get_keyboard().and_then(|kb| kb.current_focus());
        if let Some(commit) = commit {
            if !commit.is_valid() {
                commit.respond("timeout");
                return;
            }
            let key = focus
                .as_ref()
                .and_then(|s| self.window_keys.get(&self.toplevel_surface(s).id()));
            if key != Some(&commit.focus) {
                commit.respond(if focus.is_none() {
                    "no_focus"
                } else {
                    "focus_changed"
                });
                return;
            }
        }
        if let Some(command) = &pending {
            if let Err(reason) = self.paste_focus(command) {
                command.respond(reason, None);
                return;
            }
        }
        if self.commit_text(text) {
            if let Some(commit) = commit {
                commit.respond("dispatched");
            }
            return;
        }
        let command = pending.unwrap_or_else(|| ime_paste(text, commit, focus, Instant::now()));
        match self.paste(&command) {
            Ok(_) => self.ime_paste_pending = true,
            Err(reason) => {
                command.respond(reason, None);
                log::debug!("IME paste cancelled: {reason}");
            }
        }
    }

    /// Read all supported MIME representations from the same source revision.
    /// Every pipe is nonblocking; stale/oversized/incomplete reads are discarded.
    pub fn read_clipboard(&mut self) -> Option<(u64, ClipboardContents)> {
        if !self.clipboard_pending_mimes.is_empty() {
            use smithay::wayland::selection::data_device::request_data_device_client_selection;
            let mut pipes = Vec::new();
            let mut request_failed = false;
            for mime in std::mem::take(&mut self.clipboard_pending_mimes) {
                let Some((mut pipe, write)) = ReadPipe::open(mime) else {
                    request_failed = true;
                    break;
                };
                if request_data_device_client_selection::<Self>(
                    &self.seat,
                    pipe.mime.clone(),
                    write,
                )
                .is_err()
                {
                    request_failed = true;
                    break;
                }
                if pipe.mime.starts_with("text/plain") || pipe.mime == "UTF8_STRING" {
                    pipe.mime = "text/plain".into();
                }
                pipes.push(pipe);
            }
            if request_failed || pipes.is_empty() {
                self.clipboard_notice = Some((self.clipboard_revision, "read_failed", true));
            } else {
                self.clipboard_readback = Some(Readback {
                    revision: self.clipboard_revision,
                    started: std::time::Instant::now(),
                    pipes,
                    total: 0,
                    decoding: None,
                });
                self.display_handle.flush_clients().ok();
            }
        }
        let mut readback = self.clipboard_readback.take()?;
        if readback.revision != self.clipboard_revision {
            return None;
        }
        if readback.started.elapsed() > Duration::from_secs(10) {
            self.clipboard_notice = Some((readback.revision, "timeout", true));
            return None;
        }
        if let Some(receiver) = &readback.decoding {
            match receiver.try_recv() {
                Ok(Ok(contents)) => return Some((readback.revision, contents)),
                Ok(Err(reason)) => {
                    self.clipboard_notice = Some((readback.revision, reason, true));
                    return None;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.clipboard_notice = Some((readback.revision, "read_failed", true));
                    return None;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    self.clipboard_readback = Some(readback);
                    return None;
                }
            }
        }
        for pipe in &mut readback.pipes {
            if let Err(reason) = pipe.drain(&mut readback.total) {
                self.clipboard_notice = Some((readback.revision, reason, true));
                return None;
            }
        }
        if readback.pipes.iter().all(|p| p.file.is_none()) {
            let pipes = std::mem::take(&mut readback.pipes);
            let has_image = pipes.iter().any(|p| p.mime.starts_with("image/"));
            let contents: ClipboardContents =
                pipes.into_iter().map(|p| (p.mime, p.bytes)).collect();
            if !has_image {
                if contents
                    .iter()
                    .any(|(_, bytes)| std::str::from_utf8(bytes).is_err())
                {
                    self.clipboard_notice = Some((readback.revision, "invalid_content", false));
                    return None;
                }
                return Some((readback.revision, contents));
            }
            match crate::clipboard::image::convert(contents) {
                Ok(receiver) => {
                    readback.decoding = Some(receiver);
                    self.clipboard_readback = Some(readback);
                }
                Err(reason) => self.clipboard_notice = Some((readback.revision, reason, true)),
            }
            None
        } else {
            self.clipboard_readback = Some(readback);
            None
        }
    }

    /// Reserve the actual surface in input order before transferring the body.
    /// Registry indices can be reused when a window closes; the WlSurface cannot.
    pub fn reserve_paste(&self, command: &PasteCommand) {
        if !command.is_valid() {
            return;
        }
        let focus = self
            .seat
            .get_keyboard()
            .and_then(|keyboard| keyboard.current_focus());
        if command.target.is_some_and(|target| {
            self.window_registry.get(target as usize)
                != focus.as_ref().map(|f| self.root_window_surface(f)).as_ref()
        }) {
            return;
        }
        *command.focus.lock().unwrap_or_else(|e| e.into_inner()) = focus;
    }

    pub fn install_clipboard_formats(&mut self, bytes: Arc<[u8]>, formats: &[FormatSpec]) -> u64 {
        let mut contents: std::collections::BTreeMap<String, Arc<[u8]>> = Default::default();
        if formats.is_empty() {
            contents.insert("text/plain".into(), bytes.clone());
        } else {
            let mut offset = 0usize;
            for f in formats {
                let Some(end) = offset.checked_add(f.size) else {
                    return self.clipboard_revision;
                };
                let Some(data) = bytes.get(offset..end) else {
                    return self.clipboard_revision;
                };
                contents.insert(f.mime.clone(), Arc::from(data));
                offset = end;
            }
        }
        if let Some(text) = contents.get("text/plain").cloned() {
            contents.insert("text/plain;charset=utf-8".into(), text.clone());
            contents.insert("UTF8_STRING".into(), text);
        }

        self.page_reader.owner = None;
        self.clipboard_revision += 1;
        self.clipboard_pending_mimes.clear();
        self.clipboard_readback = None;
        set_data_device_selection(
            &self.display_handle,
            &self.seat,
            contents.keys().cloned().collect(),
            Snapshot {
                bytes,
                formats: Arc::new(contents),
                revision: self.clipboard_revision,
            },
        );
        self.clipboard_revision
    }

    fn paste_focus(&self, command: &PasteCommand) -> Result<WlSurface, &'static str> {
        if !command.is_valid() {
            return Err("cancelled");
        }
        let keyboard = self.seat.get_keyboard().ok_or("no_focus")?;
        let focus = keyboard.current_focus().ok_or("no_focus")?;
        if command
            .focus
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            != Some(&focus)
        {
            return Err("focus_changed");
        }
        Ok(focus)
    }

    /// Dispatch immediately. Only the gate can acknowledge this revision.
    pub fn paste(&mut self, command: &PasteCommand) -> Result<u64, &'static str> {
        let focus = self.paste_focus(command)?;
        if self.clipboard_paste.busy() {
            return Err("busy");
        }
        let revision = self.install_clipboard_formats(command.text.clone(), &command.formats);
        log::debug!(
            "Dispatching paste request={} revision={}",
            command.id,
            revision
        );
        self.display_handle.flush_clients().ok();
        self.clipboard_paste
            .begin(command.clone(), revision, focus, Instant::now());
        self.paste_shortcut(command.shortcut);
        self.display_handle.flush_clients().ok();
        Ok(revision)
    }

    pub fn paste_shortcut(&mut self, shortcut: Shortcut) {
        let keyboard = self.seat.get_keyboard().unwrap();
        let held = keyboard.pressed_keys();
        let (modifiers, key): (&[u32], u32) = match shortcut {
            Shortcut::CtrlV => (&[37], 55),
            Shortcut::CtrlShiftV => (&[37, 50], 55),
            Shortcut::ShiftInsert => (&[50], 118),
        };
        // Preserve real held keys, even if physical Ctrl was released while the
        // browser was acquiring/transferring the clipboard. Do not leak Alt/Meta.
        let changed: Vec<_> = [37, 105, 50, 62, 64, 108, 133, 134]
            .into_iter()
            .filter_map(|code| {
                let was_down = held.contains(&Keycode::from(code));
                (was_down != modifiers.contains(&code)).then_some((code, was_down))
            })
            .collect();
        let time = (self.start_time.elapsed().as_millis() & 0xFFFFFFFF) as u32;
        let mut send = |code: u32, down| {
            keyboard.input::<(), _>(
                self,
                Keycode::from(code),
                if down {
                    KeyState::Pressed
                } else {
                    KeyState::Released
                },
                SERIAL_COUNTER.next_serial(),
                time,
                |_, _, _| FilterResult::Forward,
            )
        };
        for &(code, was_down) in &changed {
            send(code, !was_down);
        }
        if held.contains(&Keycode::from(key)) {
            send(key, false);
        }
        send(key, true);
        send(key, false);
        if held.contains(&Keycode::from(key)) {
            send(key, true);
        }
        for &(code, was_down) in changed.iter().rev() {
            send(code, was_down);
        }
    }
}

/// Wayland clients may read old offers after a new selection is installed. The
/// bytes belong to the offer, never to a mutable global "pending paste".
pub(super) fn send_snapshot(fd: OwnedFd, snapshot: Snapshot, read: Option<gate::PasteRead>) {
    let complete = move |delivered| {
        if let Some(read) = read {
            read.finish(delivered, Instant::now());
        }
    };
    log::debug!(
        "Serving clipboard revision={} bytes={}",
        snapshot.revision,
        snapshot.bytes.len()
    );
    static WRITERS: OnceLock<Arc<tokio::sync::Semaphore>> = OnceLock::new();
    let Ok(permit) = WRITERS
        .get_or_init(|| Arc::new(tokio::sync::Semaphore::new(64)))
        .clone()
        .try_acquire_owned()
    else {
        complete(false);
        return;
    };
    let flags = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_GETFL) };
    if flags < 0
        || unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0
    {
        complete(false);
        return;
    }
    // The compositor runs on a synchronous thread, outside the web server's
    // Tokio runtime. A single bounded writer runtime serves all selection FDs.
    static RUNTIME: OnceLock<Option<tokio::runtime::Runtime>> = OnceLock::new();
    let Some(runtime) = RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .thread_name("clipboard-writer")
            .enable_all()
            .build()
            .ok()
    }) else {
        complete(false);
        return;
    };
    runtime.spawn(async move {
        let _permit = permit;
        let Ok(file) = tokio::io::unix::AsyncFd::new(std::fs::File::from(fd)) else {
            complete(false);
            return;
        };
        let write = async {
            let mut remaining = snapshot.bytes.as_ref();
            while !remaining.is_empty() {
                let mut ready = file.writable().await?;
                match ready.try_io(|fd| fd.get_ref().write(remaining)) {
                    Ok(Ok(0)) => return Err(std::io::Error::from(std::io::ErrorKind::WriteZero)),
                    Ok(Ok(n)) => remaining = &remaining[n..],
                    Ok(Err(e)) => return Err(e),
                    Err(_) => continue,
                }
            }
            Ok::<_, std::io::Error>(())
        };
        let delivered = matches!(
            tokio::time::timeout(Duration::from_secs(10), write).await,
            Ok(Ok(()))
        );
        // Publish EOF before reporting this read to the compositor.
        drop(file);
        complete(delivered);
    });
}

#[cfg(test)]
mod tests;

/// Only the compositor thread owns selection readback state.
pub struct Readback {
    revision: u64,
    started: std::time::Instant,
    pipes: Vec<ReadPipe>,
    total: usize,
    decoding: Option<crate::clipboard::image::Receiver>,
}
struct ReadPipe {
    mime: String,
    file: Option<std::fs::File>,
    bytes: Vec<u8>,
}

impl ReadPipe {
    fn open(mime: String) -> Option<(Self, OwnedFd)> {
        use rustix::{
            fs::{fcntl_setfl, OFlags},
            pipe::{pipe_with, PipeFlags},
        };

        let (read, write) = pipe_with(PipeFlags::CLOEXEC).ok()?;
        // Only the compositor end is nonblocking. The client can use write_all.
        fcntl_setfl(&read, OFlags::NONBLOCK).ok()?;
        Some((
            Self {
                mime,
                file: Some(read.into()),
                bytes: Vec::new(),
            },
            write,
        ))
    }

    fn drain(&mut self, total: &mut usize) -> Result<(), &'static str> {
        self.drain_limited(total, crate::clipboard::MAX_CLIPBOARD_BYTES)
    }

    fn drain_limited(&mut self, total: &mut usize, limit: usize) -> Result<(), &'static str> {
        if let Some(file) = &mut self.file {
            let mut buffer = [0u8; 8192];
            loop {
                match file.read(&mut buffer) {
                    Ok(0) => {
                        self.file = None;
                        break;
                    }
                    Ok(n) => {
                        *total += n;
                        if *total > limit {
                            return Err("limit");
                        }
                        self.bytes.extend_from_slice(&buffer[..n]);
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                    Err(_) => return Err("read_failed"),
                }
            }
        }
        Ok(())
    }
}
