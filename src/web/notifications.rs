//! One private, inherited socket per launch. The manager counts even with no
//! viewers. Only live, full desktop channels subscribe to transient text.
use crate::remote::notifications::{Action, Batch};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    io,
    os::unix::net::UnixStream,
    sync::{Arc, Mutex},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    sync::{broadcast, mpsc, Notify},
};

type CommandTx = mpsc::Sender<(u32, Action)>;

struct Runtime {
    key: String,
    unread: u32,
    commands: CommandTx,
}

#[derive(Default)]
struct Desktop {
    visible: Vec<String>,
    // A timeout on another device must not dismiss this page's hidden or
    // hovered notice. Only identity is kept, never any of the message text.
    notice: Option<(String, u32)>,
}

#[derive(Default)]
struct State {
    apps: HashMap<String, Runtime>,
    pages: HashMap<String, Desktop>,
}

pub struct Hub {
    state: Mutex<State>,
    events: broadcast::Sender<Arc<str>>,
    pub changed: Notify,
}

impl Default for Hub {
    fn default() -> Self {
        Self {
            state: Mutex::default(),
            events: broadcast::channel(16).0,
            changed: Notify::new(),
        }
    }
}

#[derive(Serialize)]
struct Event<'a> {
    app: &'a str,
    key: &'a str,
    #[serde(flatten)]
    batch: Batch,
}

impl Hub {
    // Only the supervisor inherits this endpoint as stdin. It gives the
    // worker, bus daemon and application /dev/null, as before.
    pub fn connect(self: &Arc<Self>, app: &str) -> io::Result<UnixStream> {
        let (local, peer) = UnixStream::pair()?;
        local.set_nonblocking(true)?;
        peer.set_nonblocking(true)?;
        let socket = tokio::net::UnixStream::from_std(local)?;
        let key = uuid::Uuid::new_v4().simple().to_string();
        let (commands, mut actions) = mpsc::channel(8);
        self.state.lock().unwrap().apps.insert(
            app.to_owned(),
            Runtime {
                key: key.clone(),
                unread: 0,
                commands,
            },
        );
        let hub = self.clone();
        let app = app.to_owned();
        tokio::spawn(async move {
            let (rx, mut tx) = socket.into_split();
            let mut lines = BufReader::new(rx).lines();
            loop {
                tokio::select! {
                    line = lines.next_line() => {
                        let Ok(Some(line)) = line else { break };
                        let Ok(batch) = serde_json::from_str(&line) else { break };
                        hub.publish(&app, &key, batch);
                    }
                    action = actions.recv() => {
                        let Some(action) = action else { break };
                        let mut bytes = serde_json::to_vec(&action).unwrap();
                        bytes.push(b'\n');
                        if tx.write_all(&bytes).await.is_err() { break; }
                    }
                }
            }
            let mut state = hub.state.lock().unwrap();
            if state.apps.get(&app).is_some_and(|r| r.key == key) {
                state.apps.remove(&app);
                hub.changed.notify_one();
            }
        });
        Ok(peer)
    }

    fn publish(&self, app: &str, key: &str, batch: Batch) {
        let mut state = self.state.lock().unwrap();
        let seen = state
            .pages
            .values()
            .any(|page| page.visible.iter().any(|id| id == app));
        let Some(runtime) = state.apps.get_mut(app).filter(|r| r.key == key) else {
            return;
        };
        if !seen && batch.count > 0 {
            runtime.unread = runtime.unread.saturating_add(batch.count);
            self.changed.notify_one();
        }
        if !state.pages.is_empty() {
            if let Some(item) = &batch.latest {
                for page in state.pages.values_mut() {
                    page.notice = Some((key.to_owned(), item.id));
                }
            }
            let data = serde_json::to_string(&Event { app, key, batch }).unwrap();
            let _ = self.events.send(format!("notification,{data}").into());
        }
    }

    pub fn unread(&self, id: &str) -> u32 {
        self.state
            .lock()
            .unwrap()
            .apps
            .get(id)
            .map_or(0, |r| r.unread)
    }

    fn subscribe(self: &Arc<Self>, session: &str) -> Subscription {
        let mut state = self.state.lock().unwrap();
        state.pages.insert(session.to_owned(), Desktop::default());
        Subscription {
            hub: self.clone(),
            session: session.to_owned(),
            events: self.events.subscribe(),
        }
    }
}

pub struct Subscription {
    hub: Arc<Hub>,
    session: String,
    events: broadcast::Receiver<Arc<str>>,
}

impl Drop for Subscription {
    fn drop(&mut self) {
        self.hub.state.lock().unwrap().pages.remove(&self.session);
    }
}

#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum Control {
    View {
        visible: Vec<String>,
    },
    Respond {
        app: String,
        key: String,
        id: u32,
        action: Action,
    },
}

impl Subscription {
    pub fn open(state: &super::SharedState, session: &str, label: &str) -> Option<Self> {
        // Shared and remote application views terminate on workers, which
        // have no AppsState, regardless of what channel label a peer sends.
        if label != "desktop" || crate::remote::worker::is_worker() {
            return None;
        }
        Some(state.apps_state()?.process.notifications.subscribe(session))
    }

    pub fn control(&self, payload: &str) {
        if payload.len() > 1024 {
            return;
        }
        let Ok(control) = serde_json::from_str(payload) else {
            return;
        };
        let mut state = self.hub.state.lock().unwrap();
        match control {
            Control::View { visible } => {
                if visible.len() > 4 || !visible.iter().all(|id| crate::remote::valid_id(id)) {
                    return;
                }
                for id in &visible {
                    if let Some(runtime) = state.apps.get_mut(id).filter(|r| r.unread != 0) {
                        runtime.unread = 0;
                        self.hub.changed.notify_one();
                    }
                }
                if let Some(page) = state.pages.get_mut(&self.session) {
                    page.visible = visible;
                }
            }
            Control::Respond {
                app,
                key,
                id,
                action,
            } => {
                if matches!(action, Action::Expire) {
                    let notice = Some((key.clone(), id));
                    if let Some(page) = state
                        .pages
                        .get_mut(&self.session)
                        .filter(|p| p.notice == notice)
                    {
                        page.notice = None;
                    }
                    if state.pages.values().any(|p| p.notice == notice) {
                        return;
                    }
                }
                if let Some(runtime) = state.apps.get(&app).filter(|r| r.key == key) {
                    let _ = runtime.commands.try_send((id, action));
                }
            }
        }
    }
}

pub async fn notice(subscription: &mut Option<Subscription>) -> String {
    if let Some(sub) = subscription {
        loop {
            match sub.events.recv().await {
                Ok(event) => return event.to_string(),
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(_) => break,
            }
        }
    }
    std::future::pending().await
}

// Taskbar snapshots use the existing shared control queue. Omit even counts
// for embedded pages, previews and clients that did not request the desktop.
pub fn without_counts(messages: &mut Arc<[String]>) {
    let Some(data) = messages.first().and_then(|m| m.strip_prefix("taskbar,")) else {
        return;
    };
    if !data.contains("\"unread\":") {
        return;
    }
    if let Ok(mut data) = serde_json::from_str::<serde_json::Value>(data) {
        if let Some(apps) = data["apps"].as_array_mut() {
            for app in apps {
                if let Some(fields) = app.as_object_mut() {
                    fields.remove("unread");
                }
            }
        }
        Arc::make_mut(messages)[0] = format!("taskbar,{data}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};
    use std::time::Duration;
    use tokio::time::timeout;

    #[tokio::test]
    async fn only_the_manager_desktop_subscribes() {
        let config = crate::config::Config::default();
        let state = crate::web::SharedState::new(
            config.clone(),
            crate::config::ui::UiConfig::from_env(&config),
            mpsc::unbounded_channel().0,
            Arc::new(crate::runtime_settings::RuntimeSettings::new(&config)),
            None,
            None,
        );
        // Even a crafted desktop channel to a worker cannot subscribe.
        assert!(Subscription::open(&state, "guest", "desktop").is_none());
        state.set_apps_state(crate::apps::api::AppsState::for_test(None, None));
        assert!(Subscription::open(&state, "embed", "input").is_none());
        assert!(Subscription::open(&state, "owner", "desktop").is_some());

        let original: Arc<[String]> =
            Arc::from([r#"taskbar,{"apps":[{"id":"a","unread":2}],"windows":[]}"#.to_owned()]);
        let mut guest = original.clone();
        without_counts(&mut guest);
        assert_eq!(guest[0], r#"taskbar,{"apps":[{"id":"a"}],"windows":[]}"#);
        assert!(original[0].contains("unread"));
    }

    async fn event(sub: &mut Subscription) -> Value {
        let msg = timeout(Duration::from_secs(1), sub.events.recv())
            .await
            .unwrap()
            .unwrap();
        serde_json::from_str(msg.strip_prefix("notification,").unwrap()).unwrap()
    }

    #[tokio::test]
    async fn no_viewer_two_pages_visibility_restart_and_eof() {
        let hub = Arc::new(Hub::default());
        let socket = || tokio::net::UnixStream::from_std(hub.connect("chat").unwrap()).unwrap();
        let mut first = socket();
        let batch = b"{\"count\":1,\"closed\":[],\"latest\":{\"id\":42,\"title\":\"private\",\"body\":\"text\"}}\n";
        first.write_all(batch).await.unwrap();
        timeout(Duration::from_secs(1), hub.changed.notified())
            .await
            .unwrap();
        let mut one = hub.subscribe("one");
        let mut two = hub.subscribe("two");
        assert!(one.events.is_empty());
        assert_eq!(hub.unread("chat"), 1);
        first.write_all(batch).await.unwrap();
        let data = event(&mut one).await;
        assert_eq!(data, event(&mut two).await);
        assert_eq!(hub.unread("chat"), 2);
        one.control(r#"{"visible":["chat","tile"]}"#);
        assert_eq!(hub.unread("chat"), 0);
        first.write_all(batch).await.unwrap();
        assert_eq!(event(&mut two).await["latest"]["title"], "private");
        assert_eq!(hub.unread("chat"), 0);
        drop(one);
        let mut reload = hub.subscribe("one");
        assert!(reload.events.is_empty());
        first.write_all(batch).await.unwrap();
        event(&mut reload).await;
        assert_eq!(hub.unread("chat"), 1);
        reload.control(r#"{"visible":["chat"]}"#);
        reload.control(r#"{"visible":[]}"#);
        first.write_all(batch).await.unwrap();
        event(&mut reload).await;
        assert_eq!(hub.unread("chat"), 1);

        let mut restart = socket();
        drop(first);
        assert_eq!(hub.unread("chat"), 0);
        restart.write_all(batch).await.unwrap();
        let next = event(&mut reload).await;
        assert_ne!(next["key"], data["key"]);
        let click = |key: &Value, id| {
            json!({"app":"chat", "key":key, "id":id, "action":"open"}).to_string()
        };
        // The second viewer hasn't seen the notice yet.
        reload.control(
            &json!({"app":"chat","key":next["key"],"id":42,"action":"expire"}).to_string(),
        );
        reload.control(&click(&data["key"], 1));
        reload.control(&click(&next["key"], 42));
        let mut lines = BufReader::new(restart).lines();
        assert_eq!(
            timeout(Duration::from_secs(1), lines.next_line())
                .await
                .unwrap()
                .unwrap()
                .unwrap(),
            r#"[42,"open"]"#
        );
        drop(lines);
        timeout(Duration::from_secs(1), async {
            while hub.unread("chat") > 0 {
                hub.changed.notified().await;
            }
        })
        .await
        .unwrap();
    }
}
