//! The supervisor owns the private bus. Neither its manager socket nor the
//! notification service runs in the process serving the application's video.
use crate::apps::app::ManagedApp;
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, VecDeque},
    io,
    os::fd::AsFd,
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::UnixStream,
    process::{Child, Command},
};
use zbus::{object_server::SignalEmitter, zvariant::Value};

const NAME: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";
const LIMIT: usize = 20;

pub fn enabled(app: &ManagedApp) -> bool {
    app.webkit_url().is_none() && !crate::apps::compat::own_session_bus(app)
}

// Only the latest text crosses the socket on each flush. Never derive Debug
// on the payloads or pass decoding errors to the runtime log.
#[derive(Serialize, Deserialize)]
pub struct Notice {
    pub id: u32,
    title: String,
    body: String,
}

#[derive(Default, Serialize, Deserialize)]
pub struct Batch {
    pub count: u32,
    pub latest: Option<Notice>,
    closed: Vec<u32>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Action {
    Open,
    Dismiss,
    Expire,
}

struct Active {
    id: u32,
    default: bool,
    published: bool,
    persistent: bool,
    expires: Option<Instant>,
}

#[derive(Default)]
struct Server {
    next: u32,
    active: VecDeque<Active>,
    pending: Batch,
    changed: Arc<tokio::sync::Notify>,
}

fn plain(value: &str, limit: usize) -> String {
    let mut text = String::new();
    let mut count = 0;
    let mut gap_start = 0;
    let mut collapse = false;
    for (i, c) in value.char_indices() {
        if count == limit {
            break;
        }
        if c.is_whitespace() {
            collapse |= c.is_control() || matches!(c, '\u{2028}' | '\u{2029}');
            continue;
        }
        if c.is_control() {
            continue;
        }

        // Only emit a gap when the text on both sides fits.
        if !text.is_empty() && gap_start < i {
            let gap = if collapse { " " } else { &value[gap_start..i] };
            let spaces = gap.chars().filter(|c| !c.is_control());
            count += spaces.clone().count();
            if count >= limit {
                break;
            }
            text.extend(spaces);
        }
        text.push(c);
        count += 1;
        gap_start = i + c.len_utf8();
        collapse = false;
    }
    text
}

impl Server {
    fn remove(&mut self, id: u32) -> Option<Active> {
        let index = self.active.iter().position(|n| n.id == id)?;
        let entry = self.active.remove(index)?;
        if entry.published {
            self.pending.closed.push(id);
            self.changed.notify_one();
        }
        if self.pending.latest.as_ref().is_some_and(|n| n.id == id) {
            self.pending.latest = None;
        }
        Some(entry)
    }

    async fn action(&mut self, emitter: &SignalEmitter<'_>, id: u32, action: Action) {
        // A zero timeout keeps the action valid until closed or replaced.
        if matches!(action, Action::Expire)
            && self.active.iter().any(|n| n.id == id && n.persistent)
        {
            return;
        }
        let Some(entry) = self.remove(id) else { return };
        if matches!(action, Action::Open) && entry.default {
            let _ = Self::action_invoked(emitter, id, "default").await;
        }
        let reason = if matches!(action, Action::Expire) {
            1
        } else {
            2
        };
        let _ = Self::notification_closed(emitter, id, reason).await;
    }

    async fn flush(&mut self, emitter: &SignalEmitter<'_>) -> Option<Batch> {
        let now = Instant::now();
        while let Some(entry) = self
            .active
            .iter()
            .find(|n| n.expires.is_some_and(|t| t <= now))
        {
            self.action(emitter, entry.id, Action::Expire).await;
        }
        if let Some(notice) = &self.pending.latest {
            if let Some(entry) = self.active.iter_mut().find(|n| n.id == notice.id) {
                entry.published = true;
            }
        } else if self.pending.closed.is_empty() && self.pending.count == 0 {
            return None;
        }
        Some(std::mem::take(&mut self.pending))
    }
}

// Serial dispatch bounds work even if a client pipelines thousands of calls.
#[zbus::interface(name = "org.freedesktop.Notifications", spawn = false)]
impl Server {
    fn get_capabilities(&self) -> Vec<&str> {
        vec!["body", "actions"]
    }

    #[zbus(out_args("name", "vendor", "version", "spec_version"))]
    fn get_server_information(&self) -> (&str, &str, &str, &str) {
        ("iVnc", "iVnc", env!("CARGO_PKG_VERSION"), "1.2")
    }

    #[allow(clippy::too_many_arguments)]
    async fn notify(
        &mut self,
        _app_name: &str,
        replaces_id: u32,
        _app_icon: &str,
        summary: &str,
        body: &str,
        actions: Vec<&str>,
        _hints: HashMap<&str, Value<'_>>,
        expire_timeout: i32,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> u32 {
        let mut entry = if let Some(index) = self.active.iter().position(|n| n.id == replaces_id) {
            self.active.remove(index).unwrap()
        } else {
            if self.active.len() == LIMIT {
                let id = self.active[0].id;
                self.remove(id);
                let _ = Self::notification_closed(&emitter, id, 4).await;
            }
            self.next = self.next.wrapping_add(1).max(1);
            self.pending.count = self.pending.count.saturating_add(1);
            Active {
                id: self.next,
                default: false,
                published: false,
                persistent: false,
                expires: None,
            }
        };
        entry.persistent = expire_timeout == 0;
        entry.default = actions.chunks_exact(2).any(|pair| pair[0] == "default");
        entry.expires = (expire_timeout > 0)
            .then(|| Instant::now() + Duration::from_millis(expire_timeout as u64));
        let id = entry.id;
        self.active.push_back(entry);
        self.pending.latest = Some(Notice {
            id,
            title: plain(summary, 200),
            body: plain(body, 500),
        });
        self.changed.notify_one();
        id
    }

    async fn close_notification(
        &mut self,
        id: u32,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> zbus::fdo::Result<()> {
        self.remove(id)
            .ok_or_else(|| zbus::fdo::Error::InvalidArgs("Unknown notification".into()))?;
        let _ = Self::notification_closed(&emitter, id, 3).await;
        Ok(())
    }

    #[zbus(signal)]
    async fn notification_closed(
        emitter: &SignalEmitter<'_>,
        id: u32,
        reason: u32,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn action_invoked(
        emitter: &SignalEmitter<'_>,
        id: u32,
        action_key: &str,
    ) -> zbus::Result<()>;
}

async fn relay(bus: zbus::Connection, manager: UnixStream) -> io::Result<()> {
    let server = bus
        .object_server()
        .interface::<_, Server>(PATH)
        .await
        .map_err(io::Error::other)?;
    let (rx, mut tx) = manager.into_split();
    let mut commands = BufReader::new(rx).lines();
    // No periodic wakeups on an idle desktop. During a burst, flush at
    // most once per 150 ms, independently of D-Bus replies and actions.
    let changed = server.get().await.changed.clone();
    let mut flush_at = None;
    loop {
        tokio::select! {
            line = commands.next_line() => {
                let Some(line) = line? else { return Ok(()) };
                let (id, action) = serde_json::from_str(&line)?;
                server.get_mut().await.action(server.signal_emitter(), id, action).await;
            }
            _ = changed.notified(), if flush_at.is_none() => {
                flush_at = Some(tokio::time::Instant::now() + Duration::from_millis(150));
            }
            _ = async { tokio::time::sleep_until(flush_at.unwrap()).await }, if flush_at.is_some() => {
                let batch = {
                    let mut service = server.get_mut().await;
                    let batch = service.flush(server.signal_emitter()).await;
                    flush_at = service.active.iter().any(|n| n.expires.is_some())
                        .then(|| tokio::time::Instant::now() + Duration::from_millis(150));
                    batch
                };
                if let Some(batch) = batch {
                    let mut bytes = serde_json::to_vec(&batch)?;
                    bytes.push(b'\n');
                    tx.write_all(&bytes).await?;
                }
            }
        }
    }
}

pub struct Bus {
    pub(super) daemon: Child,
    socket: PathBuf,
    relay: tokio::task::JoinHandle<io::Result<()>>,
}

impl Drop for Bus {
    fn drop(&mut self) {
        self.relay.abort();
        let _ = self.daemon.start_kill();
        let _ = std::fs::remove_file(&self.socket);
    }
}

pub(super) async fn start(dir: &Path, manager: UnixStream, daemon: &str) -> Option<(Bus, String)> {
    // dir is the generated /tmp/ivnc-<hex> directory owned by this supervisor.
    // No includes or service directories: in particular no secrets provider,
    // portal, dconf or systemd activation.
    let address = format!("unix:path={}/bus", dir.display());
    let config = dir.join("bus.conf");
    let uid = unsafe { libc::geteuid() };
    std::fs::write(
        &config,
        format!(
            r#"<busconfig>
      <type>session</type><listen>{address}</listen><auth>EXTERNAL</auth>
      <policy context="default">
        <deny user="*"/><allow user="{uid}"/>
        <allow own="*"/><allow send_destination="*"/><allow receive_sender="*"/>
      </policy>
      <limit name="max_message_size">262144</limit>
      <limit name="max_incoming_bytes">1048576</limit>
      <limit name="max_outgoing_bytes">1048576</limit>
      <limit name="max_completed_connections">64</limit>
    </busconfig>"#
        ),
    )
    .ok()?;
    let mut cmd = Command::new(daemon);
    cmd.arg("--nofork")
        .arg("--nopidfile")
        .arg("--print-address=1")
        .arg(format!("--config-file={}", config.display()))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    // Spawned on the supervisor's main thread. Also stop on abrupt loss of
    // the supervisor itself, before it can run normal process group cleanup.
    let parent = std::process::id() as i32;
    unsafe {
        cmd.pre_exec(move || {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM) != 0 || libc::getppid() != parent
            {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = cmd.spawn().ok()?;
    // Wait for readiness, never connect to an address supplied by stdout.
    child.stdout.take()?.read_u8().await.ok()?;
    let connection = zbus::connection::Builder::address(address.as_str())
        .ok()?
        .max_queued(8)
        .serve_at(PATH, Server::default())
        .ok()?
        .name(NAME)
        .ok()?
        .build()
        .await
        .ok()?;
    let relay = tokio::spawn(relay(connection, manager));
    Some((
        Bus {
            daemon: child,
            socket: dir.join("bus"),
            relay,
        },
        address,
    ))
}

pub async fn attach(launch: &mut super::worker::Launch, dir: &Path) -> Option<Bus> {
    if !enabled(&launch.app) {
        return None;
    }
    let result = tokio::time::timeout(Duration::from_millis(95), async {
        let fd = io::stdin().as_fd().try_clone_to_owned().ok()?;
        let socket = std::os::unix::net::UnixStream::from(fd);
        socket.peer_addr().ok()?;
        let manager = UnixStream::from_std(socket).ok()?;
        start(dir, manager, "dbus-daemon").await
    })
    .await
    .ok()
    .flatten();
    let Some((bus, address)) = result else {
        let _ = std::fs::remove_file(dir.join("bus"));
        eprintln!("Application notifications unavailable, continuing without a session bus");
        return None;
    };
    launch
        .env
        .push(("DBUS_SESSION_BUS_ADDRESS".into(), address.into()));
    Some(bus)
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::StreamExt;
    use tokio::time::timeout;

    #[test]
    fn chrome_notification_body() {
        assert_eq!(
            plain("127.0.0.1:37847\n\n晚上一起吃饭吗？", 500),
            "127.0.0.1:37847 晚上一起吃饭吗？"
        );
    }

    #[test]
    fn plain_preserves_internal_spaces_and_collapses_line_breaks() {
        assert_eq!(plain(" \tA  B\x07C \r\n\x7f \t D\n ", 200), "A  BC D");
        assert_eq!(plain("甲   \t乙", 3), "甲 乙");
        assert_eq!(plain("甲   \t乙", 2), "甲");
    }

    #[test]
    fn user_session_wins() {
        let mut app = ManagedApp::for_test("chat", crate::apps::app::AppType::DesktopApp);
        for cmd in [
            "dbus-run-session -- chat",
            "env A=b '/usr/bin/dbus-run-session' -- chat",
            "exec dbus-run-session -- chat $ARGS",
            "DBUS_SESSION_BUS_ADDRESS=unix:path=/tmp/custom chat",
        ] {
            app.exec_command = Some(cmd.into());
            assert!(!enabled(&app));
        }
        app.exec_command = Some("chat --dbus-run-session-fake".into());
        assert!(enabled(&app));
        let key = "DBUS_SESSION_BUS_ADDRESS";
        app.env_vars = Some(HashMap::from([(
            key.to_owned(),
            "unix:path=/custom".to_owned(),
        )]));
        assert!(!enabled(&app));
        let env = crate::apps::native::app_environment(
            &app,
            Path::new("/home"),
            [(key.into(), "host".into())],
        );
        assert_eq!(env[std::ffi::OsStr::new(key)], "unix:path=/custom");
    }

    #[tokio::test]
    async fn missing_or_failed_daemon_has_no_session() {
        let dir = tempfile::tempdir().unwrap();
        for daemon in ["/no/such/dbus-daemon", "/bin/false"] {
            let (manager, _peer) = UnixStream::pair().unwrap();
            assert!(start(dir.path(), manager, daemon).await.is_none());
            assert!(!dir.path().join("bus").exists());
        }
    }

    async fn next<T>(signals: &mut zbus::proxy::SignalStream<'_>) -> T
    where
        T: serde::de::DeserializeOwned + zbus::zvariant::Type,
    {
        let signal = timeout(Duration::from_secs(2), signals.next())
            .await
            .unwrap()
            .unwrap();
        signal.body().deserialize().unwrap()
    }

    #[tokio::test]
    async fn private_daemon_round_trip() {
        if std::process::Command::new("dbus-daemon")
            .arg("--version")
            .output()
            .is_err()
        {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let (manager, peer) = UnixStream::pair().unwrap();
        let before = Instant::now();
        let (mut bus, address) = timeout(
            Duration::from_secs(2),
            start(dir.path(), manager, "dbus-daemon"),
        )
        .await
        .unwrap()
        .expect("private session");
        eprintln!("Private bus ready in {:?}", before.elapsed());
        let client = zbus::connection::Builder::address(address.as_str())
            .unwrap()
            .build()
            .await
            .unwrap();
        let dbus = zbus::fdo::DBusProxy::new(&client).await.unwrap();
        assert!(dbus
            .list_activatable_names()
            .await
            .unwrap()
            .iter()
            .all(|n| n.as_str() == "org.freedesktop.DBus"));
        let proxy = zbus::Proxy::new(&client, NAME, PATH, NAME).await.unwrap();
        let capabilities: Vec<String> = proxy.call("GetCapabilities", &()).await.unwrap();
        assert_eq!(capabilities, ["body", "actions"]);
        let info: (String, String, String, String) =
            proxy.call("GetServerInformation", &()).await.unwrap();
        assert_eq!(info.3, "1.2");
        let mut action = proxy.receive_signal("ActionInvoked").await.unwrap();
        let mut closed = proxy.receive_signal("NotificationClosed").await.unwrap();
        let (rx, mut tx) = peer.into_split();
        let mut messages = BufReader::new(rx).lines();
        let send = |id, actions: Vec<&'static str>| {
            let proxy = &proxy;
            async move {
                let hints = HashMap::from([("image-path", Value::from("file:///etc/passwd"))]);
                let id: u32 = proxy
                    .call(
                        "Notify",
                        &(
                            "untrusted",
                            id,
                            "/tmp/absent",
                            "marker\n\u{7f}<b>".repeat(80),
                            "界\t".repeat(25000),
                            actions,
                            hints,
                            -1i32,
                        ),
                    )
                    .await
                    .unwrap();
                id
            }
        };
        let id = send(0u32, vec![]).await;
        assert_ne!(id, 0);
        assert_eq!(send(id, vec!["default", "Open"]).await, id);
        let line = timeout(Duration::from_secs(2), messages.next_line())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let batch: Batch = serde_json::from_str(&line).unwrap();
        let n = batch.latest.unwrap();
        assert_eq!((n.id, batch.count), (id, 1));
        assert_eq!(n.title, "marker <b>".repeat(20));
        assert_eq!(n.body, "界 ".repeat(249) + "界");
        tx.write_all(format!("[{id},\"open\"]\n").as_bytes())
            .await
            .unwrap();
        assert_eq!(
            next::<(u32, String)>(&mut action).await,
            (id, "default".into())
        );
        assert_eq!(next::<(u32, u32)>(&mut closed).await, (id, 2));
        let other = send(id, vec!["not-default", "open"]).await;
        assert_ne!(other, id);
        proxy
            .call::<_, _, ()>("CloseNotification", &other)
            .await
            .unwrap();
        assert_eq!(next::<(u32, u32)>(&mut closed).await, (other, 3));
        assert!(proxy
            .call::<_, _, ()>("CloseNotification", &other)
            .await
            .is_err());
        for file in std::fs::read_dir(dir.path()).unwrap().flatten() {
            if file.file_type().unwrap().is_file() {
                assert!(!std::fs::read_to_string(file.path())
                    .unwrap()
                    .contains("marker"));
            }
        }
        bus.daemon.kill().await.unwrap();
    }

    #[tokio::test]
    async fn flood_keeps_only_twenty_ids_and_coalesces_before_the_manager() {
        if std::process::Command::new("dbus-daemon")
            .arg("--version")
            .output()
            .is_err()
        {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let (manager, peer) = UnixStream::pair().unwrap();
        let (mut bus, address) = start(dir.path(), manager, "dbus-daemon").await.unwrap();
        let client = zbus::connection::Builder::address(address.as_str())
            .unwrap()
            .build()
            .await
            .unwrap();
        let proxy = zbus::Proxy::new(&client, NAME, PATH, NAME).await.unwrap();
        let mut messages = BufReader::new(peer).lines();
        let before = Instant::now();
        let drain = async {
            let mut total = 0;
            let mut batches = 0;
            while total < 10_000 {
                let line = messages.next_line().await.unwrap().unwrap();
                let batch: Batch = serde_json::from_str(&line).unwrap();
                total += batch.count;
                batches += 1;
                assert!(batch.closed.len() <= LIMIT);
                assert_eq!(batch.latest.unwrap().id, total);
            }
            assert_eq!(total, 10_000);
            batches
        };
        let flood = futures::stream::iter(0..10_000)
            .map(|_| async {
                let _: u32 = proxy
                    .call(
                        "Notify",
                        &(
                            "chat",
                            0u32,
                            "",
                            "hello",
                            "world",
                            Vec::<&str>::new(),
                            HashMap::<&str, Value<'_>>::new(),
                            -1i32,
                        ),
                    )
                    .await
                    .unwrap();
            })
            .buffer_unordered(16)
            .collect::<()>();
        let (batches, ()) = timeout(Duration::from_secs(45), async {
            tokio::join!(drain, flood)
        })
        .await
        .unwrap();
        eprintln!(
            "10000 notifications in {:?}, {batches} batches",
            before.elapsed()
        );
        assert!(batches <= before.elapsed().as_millis() / 150 + 2);
        assert!(proxy
            .call::<_, _, ()>("CloseNotification", &9980u32)
            .await
            .is_err());
        proxy
            .call::<_, _, ()>("CloseNotification", &9981u32)
            .await
            .unwrap();
        bus.daemon.kill().await.unwrap();
    }
}
