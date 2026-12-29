use super::{history::History, pty::Pty};
use crate::config::TerminalConfig;
use log::warn;
use std::collections::VecDeque;
use std::fs::File;
use std::io::{self, Read, Write};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::unix::AsyncFd;
use tokio::sync::{watch, Notify};
use uuid::Uuid;

const MAX_SESSIONS: usize = 8;
const IDLE: Duration = Duration::from_secs(3600);
const WINDOW: u64 = 112 * 1024;
const CHUNK: usize = 32 * 1024;
const INPUT_LIMIT: usize = 16 * 1024 * 1024;
const REPLAY_LIMIT: u64 = 256 * 1024;

#[derive(Default)]
pub struct Registry(Mutex<Pool>);

#[derive(Default)]
struct Pool {
    sessions: Vec<Arc<Session>>,
    stopped: bool,
}

#[derive(Debug)]
pub(super) enum AttachError {
    Displaced,
    Full,
    Failed(String),
}

impl Registry {
    pub(super) fn attach(
        &self,
        config: &TerminalConfig,
        id: Option<&str>,
        offset: u64,
        previous: Option<u64>,
        owner: &str,
    ) -> Result<Attachment, AttachError> {
        let mut pool = self.0.lock().unwrap();
        if pool.stopped {
            return Err(AttachError::Failed("terminal shutting down".into()));
        }
        let sessions = &mut pool.sessions;
        let now = Instant::now();
        sessions.retain(|s| {
            let active = s.state.lock().unwrap().active(now);
            if !active {
                s.wake.notify_one();
            }
            active
        });
        let existing = match id {
            Some(id) => sessions.iter().find(|s| s.id == id),
            None => sessions
                .iter()
                .filter_map(|s| {
                    let state = s.state.lock().unwrap();
                    state.window.is_none().then_some((state.detached, s))
                })
                .max_by_key(|(last, _)| *last)
                .map(|(_, s)| s),
        };
        if let Some(session) = existing {
            // A page that missed its displacement notice must not steal the new
            // owner's shell on an automatic retry. Reloads and clicks omit previous.
            if let Some(previous) = previous {
                let state = session.state.lock().unwrap();
                if state.window.as_ref().is_some_and(|w| w.owner != owner)
                    && state.generation != previous
                {
                    return Err(AttachError::Displaced);
                }
            }
            return Ok(session.attach(if id.is_some() { offset } else { 0 }, owner));
        }
        if sessions.len() == MAX_SESSIONS {
            let oldest = sessions
                .iter()
                .enumerate()
                .filter_map(|(i, s)| {
                    let state = s.state.lock().unwrap();
                    state.idle_since.map(|_| (state.detached, i))
                })
                .min();
            let (_, i) = oldest.ok_or(AttachError::Full)?;
            sessions.swap_remove(i).stop();
        }
        let (shell, pty, io) = Pty::spawn(config).map_err(AttachError::Failed)?;
        let session = Arc::new(Session {
            id: Uuid::new_v4().simple().to_string(),
            shell,
            state: Mutex::new(State {
                pty: Some(pty),
                detached: now,
                history: History::default(),
                input: VecDeque::new(),
                window: None,
                generation: 0,
                idle_since: None,
            }),
            wake: Notify::new(),
            changed: watch::channel(()).0,
        });
        let attachment = session.attach(0, owner);
        sessions.push(session.clone());
        tokio::spawn(session.run(io));
        Ok(attachment)
    }

    pub fn shutdown(&self) {
        let mut pool = self.0.lock().unwrap();
        pool.stopped = true;
        for s in pool.sessions.drain(..) {
            s.stop();
        }
    }
}

impl Drop for Registry {
    fn drop(&mut self) {
        self.shutdown();
    }
}

struct Session {
    id: String,
    shell: String,
    state: Mutex<State>,
    wake: Notify,
    changed: watch::Sender<()>,
}

struct Window {
    sent: u64,
    acked: u64,
    owner: String,
}

struct State {
    pty: Option<Pty>,
    history: History,
    input: VecDeque<u8>,
    generation: u64,
    window: Option<Window>,
    detached: Instant,
    idle_since: Option<Instant>,
}

impl State {
    fn active(&mut self, now: Instant) -> bool {
        let Some(pty) = &self.pty else { return false };
        if self.window.is_some() || !pty.idle() {
            self.idle_since = None;
        } else if now.saturating_duration_since(*self.idle_since.get_or_insert(now)) >= IDLE {
            self.pty = None;
            return false;
        }
        true
    }

    fn budget(&self) -> usize {
        self.window.as_ref().map_or(CHUNK, |w| {
            WINDOW
                .saturating_sub(self.history.end - w.acked)
                .min(CHUNK as u64) as usize
        })
    }
}

impl Session {
    fn attach(self: &Arc<Self>, offset: u64, owner: &str) -> Attachment {
        let mut state = self.state.lock().unwrap();
        let (start, modes) = if offset == 0 {
            state.history.recent(REPLAY_LIMIT)
        } else {
            state.history.resume(offset)
        };
        state.generation += 1;
        state.window = Some(Window {
            sent: start,
            acked: start,
            owner: owner.into(),
        });
        state.idle_since = None;
        state.input.clear();
        self.changed.send_replace(());
        self.wake.notify_one();
        Attachment {
            session: self.clone(),
            generation: state.generation,
            start,
            modes,
            replay: state.history.end,
        }
    }

    fn stop(&self) {
        self.state.lock().unwrap().pty = None;
        self.wake.notify_one();
        self.changed.send_replace(());
    }

    async fn run(self: Arc<Self>, io: AsyncFd<File>) {
        if let Err(err) = self.pump(io).await {
            if err.raw_os_error() != Some(libc::EIO) {
                warn!("terminal PTY failed: {err}");
            }
        }
        self.stop();
    }

    async fn pump(&self, io: AsyncFd<File>) -> io::Result<()> {
        let mut check = tokio::time::interval(Duration::from_secs(5));
        let mut buf = vec![0; CHUNK];
        loop {
            let (read, write) = {
                let state = self.state.lock().unwrap();
                if state.pty.is_none() {
                    return Ok(());
                }
                (state.budget() > 0, !state.input.is_empty())
            };
            tokio::select! {
                _ = self.wake.notified() => {}
                _ = check.tick() => {
                    let mut state = self.state.lock().unwrap();
                    let Some(pty) = state.pty.as_mut() else { return Ok(()) };
                    if pty.finished()? || !state.active(Instant::now()) {
                        return Ok(());
                    }
                }
                ready = io.readable(), if read => {
                    let mut ready = ready?;
                    let mut state = self.state.lock().unwrap();
                    // An attach or takeover may have changed the window while waiting.
                    let limit = state.budget();
                    if limit == 0 { continue; }
                    if let Ok(result) = ready.try_io(|io| io.get_ref().read(&mut buf[..limit])) {
                        let n = result?;
                        if n == 0 { return Ok(()); }
                        state.history.push(&buf[..n]);
                        if state.window.is_some() {
                            self.changed.send_replace(());
                        }
                    }
                }
                ready = io.writable(), if write => {
                    let mut ready = ready?;
                    let mut state = self.state.lock().unwrap();
                    if state.input.is_empty() { continue; }
                    if let Ok(result) = ready.try_io(|io| io.get_ref().write(state.input.as_slices().0)) {
                        state.input.drain(..result?);
                    }
                }
            }
        }
    }
}

pub(super) struct Attachment {
    session: Arc<Session>,
    pub generation: u64,
    pub start: u64,
    pub replay: u64,
    pub modes: Option<String>,
}

pub(super) enum Output {
    Bytes(Vec<u8>),
    Displaced,
    Exit,
}

impl Attachment {
    pub fn id(&self) -> &str {
        &self.session.id
    }
    pub fn shell(&self) -> &str {
        &self.session.shell
    }

    pub fn subscribe(&self) -> watch::Receiver<()> {
        self.session.changed.subscribe()
    }

    pub fn next(&self) -> Option<Output> {
        let mut state = self.session.state.lock().unwrap();
        if self.generation != state.generation {
            return Some(Output::Displaced);
        }
        let State {
            window,
            history,
            pty,
            ..
        } = &mut *state;
        let w = window.as_mut()?;
        if w.sent < history.start() {
            // Skipped the tail of a control string longer than the entire ring.
            w.sent = history.start();
            w.acked = w.sent;
            self.session.wake.notify_one();
        }
        if w.sent == history.end {
            return pty.is_none().then_some(Output::Exit);
        }
        let end = if w.sent < self.replay {
            self.replay
        } else {
            history.end
        };
        let len = (end - w.sent)
            .min(CHUNK as u64)
            .min(WINDOW - (w.sent - w.acked));
        if len == 0 {
            return None;
        }
        let frame = history.frame(w.sent, len as usize);
        w.sent += len;
        Some(Output::Bytes(frame))
    }

    pub fn ack(&self, offset: u64) {
        let mut state = self.session.state.lock().unwrap();
        if self.generation == state.generation {
            if let Some(w) = &mut state.window {
                if w.acked < offset && offset <= w.sent {
                    w.acked = offset;
                    self.session.wake.notify_one();
                    self.session.changed.send_replace(());
                }
            }
        }
    }

    pub fn input(&self, bytes: &[u8]) -> bool {
        let mut state = self.session.state.lock().unwrap();
        if self.generation == state.generation && state.pty.is_some() {
            if state.input.len() + bytes.len() > INPUT_LIMIT {
                return false;
            }
            state.input.extend(bytes);
            self.session.wake.notify_one();
        }
        true
    }

    pub fn resize(&self, cols: u16, rows: u16, redraw: bool) {
        let state = self.session.state.lock().unwrap();
        if let Some(pty) = state
            .pty
            .as_ref()
            .filter(|_| self.generation == state.generation)
        {
            pty.resize(cols, rows, redraw);
        }
    }
}

impl Drop for Attachment {
    fn drop(&mut self) {
        let mut state = self.session.state.lock().unwrap();
        if self.generation == state.generation {
            state.window = None;
            state.detached = Instant::now();
            state.input.clear();
            state.active(Instant::now());
            self.session.wake.notify_one();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::time::timeout;

    fn config() -> TerminalConfig {
        TerminalConfig {
            shell: "/bin/sh".into(),
            cwd: "/".into(),
            ..Default::default()
        }
    }

    fn open(registry: &Registry) -> Attachment {
        registry.attach(&config(), None, 0, None, "page").unwrap()
    }

    async fn output(a: &Attachment) -> Output {
        timeout(Duration::from_secs(10), async {
            let mut changed = a.subscribe();
            loop {
                if let Some(event) = a.next() {
                    return event;
                }
                changed.changed().await.unwrap();
            }
        })
        .await
        .expect("no PTY output")
    }

    async fn until(a: &Attachment, marker: &str) -> (u64, String) {
        let mut bytes = Vec::new();
        loop {
            let Output::Bytes(frame) = output(a).await else {
                panic!("unexpected end")
            };
            let offset = u64::from_be_bytes(frame[..8].try_into().unwrap());
            a.ack(offset);
            bytes.extend_from_slice(&frame[8..]);
            let text = String::from_utf8_lossy(&bytes);
            if text.contains(marker) {
                return (offset, text.into_owned());
            }
        }
    }

    #[tokio::test]
    async fn reconnect_and_takeover_preserve_the_shell_and_fence_old_input() {
        let registry = Registry::default();
        let first = open(&registry);
        first.input(b"cd /tmp; export SAVED=$$; printf 'started:%s\\n' $$; echo fin\"\"ished\n");
        let (end, text) = until(&first, "finished").await;
        let pid = text
            .lines()
            .find_map(|l| l.split_once("started:")?.1.parse::<u32>().ok())
            .unwrap();
        let second = registry
            .attach(&config(), Some(first.id()), end, None, "page")
            .unwrap();
        assert_eq!(second.start, end);
        assert!(matches!(first.next(), Some(Output::Displaced)));
        assert!(matches!(
            registry.attach(
                &config(),
                Some(first.id()),
                end,
                Some(first.generation),
                "other"
            ),
            Err(AttachError::Displaced)
        ));
        first.input(b"exit\n");
        first.ack(u64::MAX);
        drop(first);
        assert_ne!(open(&registry).id(), second.id());
        second.input(b"printf 'resumed:%s:%s:%s\\n' $$ \"$SAVED\" \"$PWD\"\n");
        let (_, text) = until(&second, &format!("resumed:{pid}:{pid}:/tmp")).await;
        assert!(!text.contains("started:"));
        let reload = registry
            .attach(&config(), Some(second.id()), 0, None, "page")
            .unwrap();
        let (_, text) = until(&reload, &format!("resumed:{pid}:{pid}:/tmp")).await;
        assert_eq!(text.matches(&format!("started:{pid}")).count(), 1);
        reload.input(b"exit\n");
        while let Output::Bytes(_) = output(&reload).await {}
        assert!(reload.session.state.lock().unwrap().pty.is_none());
        assert_ne!(
            registry
                .attach(&config(), Some(reload.id()), 0, None, "page")
                .unwrap()
                .id(),
            reload.id()
        );
    }

    #[tokio::test]
    async fn full_window_pauses_reads_but_input_and_resize_still_work() {
        let registry = Registry::default();
        let a = open(&registry);
        a.input(b"head -c 262144 /dev/zero\n");
        let mut sent = 0;
        while sent < WINDOW {
            let Output::Bytes(frame) = output(&a).await else {
                panic!()
            };
            sent += (frame.len() - 8) as u64;
        }
        assert_eq!(sent, WINDOW);
        a.ack(sent + 1);
        assert!(a.next().is_none());
        assert_eq!(a.session.state.lock().unwrap().budget(), 0);
        a.resize(79, 29, false);
        a.input(b"\x03");
        // The foreground group must change back to the shell without a single ACK.
        timeout(Duration::from_secs(10), async {
            while !a.session.state.lock().unwrap().pty.as_ref().unwrap().idle() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert_eq!(a.session.state.lock().unwrap().history.end, WINDOW);
        a.ack(123);
        a.ack(1);
        let Output::Bytes(frame) = output(&a).await else {
            panic!()
        };
        assert!(frame.len() <= 8 + 123);
        a.ack(sent);
        a.input(b"stty size; printf 'done%s\\n' ok\n");
        let (_, text) = until(&a, "doneok").await;
        assert!(text.contains("29 79"));
    }

    #[tokio::test]
    async fn detached_session_drains_without_acks_and_reaps_the_shell() {
        let registry = Registry::default();
        let a = open(&registry);
        let session = a.session.clone();
        let mut changed = a.subscribe();
        a.input(b"head -c 1200000 /dev/zero; printf 'finished%s\\n' ok; exit\n");
        while a.session.state.lock().unwrap().budget() > 0 {
            assert!(matches!(output(&a).await, Output::Bytes(_)));
        }
        drop(a);
        timeout(Duration::from_secs(10), async {
            while session.state.lock().unwrap().pty.is_some() {
                changed.changed().await.unwrap();
            }
        })
        .await
        .unwrap();
        let state = session.state.lock().unwrap();
        assert!(state.history.start() > 0);
        let tail = state.history.frame(state.history.end - 64, 64);
        assert!(String::from_utf8_lossy(&tail).contains("finishedok"));
    }

    #[tokio::test]
    async fn idle_hour_begins_after_the_foreground_program_exits() {
        let registry = Registry::default();
        let a = open(&registry);
        a.input(b"sh -c 'echo fg$1; read answer' sh ready; echo back\"\"home\n");
        until(&a, "fgready").await;
        let session = a.session.clone();
        drop(a);
        let later = Instant::now() + IDLE * 2;
        {
            let mut s = session.state.lock().unwrap();
            assert!(s.active(later));
            assert!(s.idle_since.is_none());
        }
        let a = open(&registry);
        assert_eq!(a.id(), session.id);
        a.input(b"done\n");
        until(&a, "backhome").await;
        drop(a);
        let mut s = session.state.lock().unwrap();
        let idle = s.idle_since.unwrap();
        assert!(s.active(idle + IDLE - Duration::from_secs(1)));
        assert!(!s.active(idle + IDLE));
        assert!(s.pty.is_none());
    }

    #[tokio::test]
    async fn reattach_notifies_a_foreground_program_even_at_the_same_size() {
        let registry = Registry::default();
        let a = open(&registry);
        a.resize(90, 40, false);
        a.input(b"sh -c 'trap \"stty size; exit 0\" WINCH; echo trap$1; while read x; do :; done' sh ready\n");
        let (end, _) = until(&a, "trapready").await;
        let id = a.id().to_owned();
        drop(a);
        let a = registry
            .attach(&config(), Some(&id), end, None, "page")
            .unwrap();
        a.resize(90, 40, true);
        a.input(b"\n");
        until(&a, "40 90").await;
    }

    #[tokio::test]
    async fn same_page_retry_can_replace_its_own_half_open_attach() {
        let registry = Registry::default();
        let first = open(&registry);
        let second = registry
            .attach(&config(), Some(first.id()), 0, None, "page")
            .unwrap();
        let retry = registry
            .attach(
                &config(),
                Some(first.id()),
                0,
                Some(first.generation),
                "page",
            )
            .unwrap();
        assert_eq!(retry.id(), first.id());
        assert!(matches!(second.next(), Some(Output::Displaced)));
        assert!(matches!(
            registry.attach(
                &config(),
                Some(first.id()),
                0,
                Some(first.generation),
                "other"
            ),
            Err(AttachError::Displaced)
        ));
    }

    #[tokio::test]
    async fn fresh_replay_is_limited_but_a_live_renderer_resumes_everything() {
        let registry = Registry::default();
        let first = open(&registry);
        let initial = first.session.state.lock().unwrap().history.end;
        first.input(b"head -c 300000 /dev/zero; printf 'replaydone\\n'\n");
        let id = first.id().to_owned();
        let session = first.session.clone();
        timeout(Duration::from_secs(5), async {
            while !session.state.lock().unwrap().input.is_empty() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        drop(first);
        timeout(Duration::from_secs(10), async {
            while session.state.lock().unwrap().history.end - initial < 300000 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        let fresh = registry
            .attach(&config(), Some(&id), 0, None, "fresh")
            .unwrap();
        assert!(fresh.modes.is_some());
        assert_eq!(fresh.replay - fresh.start, REPLAY_LIMIT);

        let parsed = 32 * 1024;
        assert!(parsed < session.state.lock().unwrap().history.end - REPLAY_LIMIT);
        let live = registry
            .attach(&config(), Some(&id), parsed, None, "live")
            .unwrap();
        assert_eq!(live.start, parsed);
        assert!(live.modes.is_none());
    }

    #[tokio::test]
    async fn large_input_reaches_a_slow_reader_and_stays_bounded() {
        let registry = Registry::default();
        let a = open(&registry);
        assert!(!a.input(&vec![b'x'; INPUT_LIMIT + 1]));
        let path = std::env::temp_dir().join(format!("ivnc-paste-{}", uuid::Uuid::new_v4()));
        let command = format!(
            "stty -echo; sh -c 'echo paste\"\"ready; sleep 1; cat > {}; echo paste\"\"done' sh\n",
            path.display()
        );
        a.input(command.as_bytes());
        until(&a, "pasteready").await;
        let line = [vec![b'x'; 1023], vec![b'\n']].concat();
        let paste = line.repeat(8 * 1024);
        assert_eq!(paste.len(), 8 * 1024 * 1024);
        assert!(a.input(&paste));
        assert!(a.input(b"\x04"));
        timeout(Duration::from_secs(20), until(&a, "pastedone"))
            .await
            .expect("slow reader did not finish");
        assert_eq!(std::fs::metadata(&path).unwrap().len(), paste.len() as u64);
        std::fs::remove_file(path).unwrap();
    }

    #[tokio::test]
    async fn newest_detached_is_reused_and_oldest_idle_is_evicted() {
        let registry = Registry::default();
        let mut owners: Vec<_> = (0..MAX_SESSIONS).map(|_| open(&registry)).collect();
        assert!(matches!(
            registry.attach(&config(), None, 0, None, "page"),
            Err(AttachError::Full)
        ));
        let busy = owners.pop().unwrap();
        busy.input(b"sh -c 'echo fg$1; read answer' sh ready\n");
        until(&busy, "fgready").await;
        let busy_session = busy.session.clone();
        drop(busy);
        assert!(matches!(
            registry.attach(&config(), Some("unknown"), 0, None, "new"),
            Err(AttachError::Full)
        ));
        let oldest = owners[0].session.clone();
        let newest = owners[1].session.clone();
        owners.drain(..2);
        let resumed = open(&registry);
        assert_eq!(resumed.id(), newest.id);
        let replacement = registry
            .attach(&config(), Some("unknown"), 0, None, "new")
            .unwrap();
        assert_ne!(replacement.id(), oldest.id);
        assert!(oldest.state.lock().unwrap().pty.is_none());
        assert!(busy_session.state.lock().unwrap().pty.is_some());
        registry.shutdown();
        assert!(busy_session.state.lock().unwrap().pty.is_none());
        assert!(owners.iter().chain([&resumed, &replacement]).all(|a| a
            .session
            .state
            .lock()
            .unwrap()
            .pty
            .is_none()));
        assert!(registry.attach(&config(), None, 0, None, "page").is_err());
    }
}
