use super::{
    engine::Engine,
    port::{AgentError, AgentEvents, AgentPort},
    run::{spawn, CursorUpdate, TaskHandle},
    store::AgentStore,
    task::{TaskState, TaskView},
};
use crate::apps::{
    api::AppsState,
    app::{AppStatus, AppType},
    error::ApiError,
};
use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        Extension, State,
    },
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use futures::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::Value;
use std::{
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex, Weak},
};
use tokio::sync::{broadcast, mpsc, watch};

const CURSOR_EVENTS: usize = 64;

pub type ConnectFuture =
    Pin<Box<dyn Future<Output = Result<(AgentPort, AgentEvents), AgentError>> + Send>>;
pub type TaskConnect = Arc<dyn Fn() -> ConnectFuture + Send + Sync>;
type ConnectorFactory = Arc<dyn Fn(&Target) -> TaskConnect + Send + Sync>;

#[derive(Clone, Debug, PartialEq, Eq)]
enum Target {
    Desktop,
    App { id: String, name: String },
}

impl Target {
    fn json(&self) -> Value {
        match self {
            Self::Desktop => serde_json::json!({"desktop": true}),
            Self::App { id, name } => serde_json::json!({"app": id, "name": name}),
        }
    }
}

#[derive(Clone, Debug)]
struct CursorNotice {
    target: Value,
    x: f64,
    y: f64,
    kind: super::task::CursorKind,
}

/// A task view together with the target it belongs to.
type Published = Option<(TaskView, Value)>;

struct ServiceEvents {
    views: watch::Receiver<Published>,
    cursors: broadcast::Receiver<CursorNotice>,
    configured: watch::Receiver<bool>,
}

struct ServiceSnapshot {
    configured: bool,
    task: Option<TaskView>,
    target: Option<Value>,
}

struct TaskEntry {
    id: u64,
    target: Target,
    handle: Arc<TaskHandle>,
}

#[derive(Default)]
struct ServiceState {
    connections: usize,
    next_task: u64,
    task: Option<TaskEntry>,
}

struct ServiceInner {
    store: Arc<AgentStore>,
    apps: Option<Arc<AppsState>>,
    connector: ConnectorFactory,
    state: Mutex<ServiceState>,
    views: watch::Sender<Published>,
    cursors: broadcast::Sender<CursorNotice>,
    configured: watch::Sender<bool>,
}

#[derive(Clone)]
pub struct AgentService {
    inner: Arc<ServiceInner>,
}

impl AgentService {
    pub fn new(
        store: Arc<AgentStore>,
        apps: Option<Arc<AppsState>>,
        agent_sender: mpsc::UnboundedSender<crate::compositor::agent_seat::AgentRequest>,
        observer: Arc<crate::compositor::observer::Observer>,
    ) -> Self {
        Self::with_connector(store, apps, production_connector(agent_sender, observer))
    }

    fn with_connector(
        store: Arc<AgentStore>,
        apps: Option<Arc<AppsState>>,
        connector: ConnectorFactory,
    ) -> Self {
        let configured = store
            .settings()
            .is_ok_and(|stored| stored.settings.configured());
        Self {
            inner: Arc::new(ServiceInner {
                store,
                apps,
                connector,
                state: Mutex::new(ServiceState {
                    next_task: 1,
                    ..ServiceState::default()
                }),
                views: watch::channel(None).0,
                cursors: broadcast::channel(CURSOR_EVENTS).0,
                configured: watch::channel(configured).0,
            }),
        }
    }

    fn events(&self) -> ServiceEvents {
        ServiceEvents {
            views: self.inner.views.subscribe(),
            cursors: self.inner.cursors.subscribe(),
            configured: self.inner.configured.subscribe(),
        }
    }

    fn snapshot(&self) -> ServiceSnapshot {
        let configured = *self.inner.configured.borrow();
        let state = self.inner.state.lock().unwrap();
        let (task, target) = state
            .task
            .as_ref()
            .map(|entry| {
                (
                    Some(entry.handle.view.borrow().clone()),
                    Some(entry.target.json()),
                )
            })
            .unwrap_or((None, None));
        ServiceSnapshot {
            configured,
            task,
            target,
        }
    }

    fn attach(&self) -> ServiceConnection {
        change_presence(&self.inner, true);
        ServiceConnection {
            inner: Arc::downgrade(&self.inner),
        }
    }

    #[cfg(test)]
    fn connection_count(&self) -> usize {
        self.inner.state.lock().unwrap().connections
    }

    pub fn settings_changed(&self) {
        match self.inner.store.settings() {
            Ok(settings) => {
                self.inner
                    .configured
                    .send_replace(settings.settings.configured());
            }
            Err(error) => log::warn!("Cannot read agent settings after saving them: {error}"),
        }
    }

    pub fn start(&self, text: String, target: &Value) -> Result<TaskView, ApiError> {
        let mut state = self.inner.state.lock().unwrap();
        if state
            .task
            .as_ref()
            .is_some_and(|entry| !ended(&entry.handle))
        {
            return Err(ApiError::new(
                "task_running",
                "Another agent task is already running",
            ));
        }
        let target = self.validate_target(target)?;
        let stored = self.inner.store.settings().map_err(ApiError::from)?;
        if !stored.settings.configured() {
            return Err(ApiError::new(
                "agent_not_configured",
                "Configure the agent model before starting a task",
            ));
        }
        let task_settings = stored.settings.task_settings();
        let engine = Engine::new(stored.engine_config()).map_err(|error| {
            ApiError::new(
                "agent_engine_invalid",
                "The agent model configuration cannot be used",
            )
            .param("detail", error.message)
        })?;
        state.next_task += 1;
        let id = state.next_task - 1;
        let connector = (self.inner.connector)(&target);
        let handle = Arc::new(spawn(id, text, task_settings, engine, move || connector()));
        handle.presence(state.connections > 0);
        let view = handle.view.borrow().clone();
        state.task = Some(TaskEntry {
            id,
            target,
            handle: Arc::clone(&handle),
        });
        drop(state);
        spawn_forwarder(Arc::downgrade(&self.inner), id, handle);
        Ok(view)
    }

    pub fn say(&self, text: String) -> Result<(), ApiError> {
        self.live_task()?.say(text);
        Ok(())
    }

    pub fn pause(&self) -> Result<(), ApiError> {
        self.live_task()?.pause();
        Ok(())
    }

    pub fn resume(&self) -> Result<(), ApiError> {
        self.live_task()?.resume();
        Ok(())
    }

    pub fn stop(&self) -> Result<(), ApiError> {
        self.task()?.stop();
        Ok(())
    }

    fn task(&self) -> Result<Arc<TaskHandle>, ApiError> {
        self.inner
            .state
            .lock()
            .unwrap()
            .task
            .as_ref()
            .map(|entry| Arc::clone(&entry.handle))
            .ok_or_else(|| ApiError::new("no_task", "No agent task exists"))
    }

    /// A finished task would silently ignore what it is told.
    fn live_task(&self) -> Result<Arc<TaskHandle>, ApiError> {
        let task = self.task()?;
        if ended(&task) {
            return Err(ApiError::new("task_ended", "The agent task has ended"));
        }
        Ok(task)
    }

    fn validate_target(&self, value: &Value) -> Result<Target, ApiError> {
        let object = value.as_object().ok_or_else(target_invalid)?;
        let app = object.get("app");
        let desktop = object.get("desktop");
        if desktop == Some(&Value::Bool(true)) && app.is_none() {
            return Ok(Target::Desktop);
        }
        let Some(id) = app.and_then(Value::as_str).filter(|id| !id.is_empty()) else {
            return Err(target_invalid());
        };
        if desktop.is_some() {
            return Err(target_invalid());
        }
        let apps = self.inner.apps.as_ref().ok_or_else(|| {
            ApiError::new(
                "target_unavailable",
                "Application management is not available on this instance",
            )
        })?;
        let app = apps
            .store
            .get_optional(id)
            .map_err(ApiError::from)?
            .ok_or_else(|| {
                ApiError::new("target_unknown", "The target application does not exist")
            })?;
        if app.id == crate::proxy_panel::BUILTIN_MIAO_ID {
            return Err(ApiError::new(
                "target_miao",
                "The built-in Miao service cannot be an agent target",
            ));
        }
        match app.app_type {
            AppType::RemoteApp => {
                return Err(ApiError::new(
                    "target_remote",
                    "Remote applications cannot be agent targets",
                ));
            }
            AppType::CliApp => {
                return Err(ApiError::new(
                    "target_cli",
                    "CLI applications cannot be agent targets",
                ));
            }
            AppType::BackgroundApp => {
                return Err(ApiError::new(
                    "target_service",
                    "Services cannot be agent targets",
                ));
            }
            AppType::DesktopApp => {}
        }
        match apps.process.in_worker(&app.id) {
            Some(true) => {}
            Some(false) => {
                return Err(ApiError::new(
                    "target_not_worker",
                    "The application is not running in its own worker",
                ));
            }
            None => {
                return Err(ApiError::new(
                    "target_not_running",
                    "The target application is not running",
                ));
            }
        }
        if apps.process.status(&app.id) != AppStatus::Running {
            return Err(ApiError::new(
                "target_not_running",
                "The target application is not running",
            ));
        }
        Ok(Target::App {
            id: app.id,
            name: app.name,
        })
    }
}

fn ended(handle: &TaskHandle) -> bool {
    matches!(
        handle.view.borrow().state,
        TaskState::Done | TaskState::Stopped
    )
}

fn target_invalid() -> ApiError {
    ApiError::new(
        "target_invalid",
        "target must be {\"app\":\"id\"} or {\"desktop\":true}",
    )
}

fn production_connector(
    agent_sender: mpsc::UnboundedSender<crate::compositor::agent_seat::AgentRequest>,
    observer: Arc<crate::compositor::observer::Observer>,
) -> ConnectorFactory {
    Arc::new(move |target| match target {
        Target::Desktop => desktop_connector(agent_sender.clone(), Arc::clone(&observer)),
        Target::App { id, .. } => worker_connector(id.clone()),
    })
}

fn desktop_connector(
    agent_sender: mpsc::UnboundedSender<crate::compositor::agent_seat::AgentRequest>,
    observer: Arc<crate::compositor::observer::Observer>,
) -> TaskConnect {
    Arc::new(move || {
        let sender = agent_sender.clone();
        let observer = Arc::clone(&observer);
        Box::pin(async move { Ok(AgentPort::local(sender, observer)) })
    })
}

fn worker_connector(id: String) -> TaskConnect {
    Arc::new(move || {
        let id = id.clone();
        Box::pin(async move { AgentPort::worker(&id).await })
    })
}

fn spawn_forwarder(inner: Weak<ServiceInner>, id: u64, handle: Arc<TaskHandle>) {
    tokio::spawn(async move {
        let mut views = handle.view.clone();
        let mut cursors = handle.cursor();
        loop {
            tokio::select! {
                changed = views.changed() => {
                    if changed.is_err() {
                        break;
                    }
                    let view = views.borrow_and_update().clone();
                    let Some(inner) = inner.upgrade() else { break };
                    publish_view(&inner, id, view);
                }
                cursor = cursors.recv() => {
                    if let Ok(cursor) = cursor {
                        let Some(inner) = inner.upgrade() else { break };
                        publish_cursor(&inner, id, cursor);
                    }
                }
                _ = handle.wait() => {
                    let view = views.borrow().clone();
                    if let Some(inner) = inner.upgrade() {
                        publish_view(&inner, id, view);
                    }
                    break;
                }
            }
        }
    });
}

/// Runs `publish` unless a newer task has replaced this one. The state stays locked
/// meanwhile, so that a late view cannot cover the newer task.
fn with_target(inner: &ServiceInner, id: u64, publish: impl FnOnce(Value)) {
    let state = inner.state.lock().unwrap();
    if let Some(entry) = state.task.as_ref().filter(|entry| entry.id == id) {
        publish(entry.target.json());
    }
}

fn publish_view(inner: &ServiceInner, id: u64, view: TaskView) {
    with_target(inner, id, |target| {
        inner.views.send_replace(Some((view, target)));
    });
}

fn publish_cursor(inner: &ServiceInner, id: u64, cursor: CursorUpdate) {
    with_target(inner, id, |target| {
        let _ = inner.cursors.send(CursorNotice {
            target,
            x: cursor.x,
            y: cursor.y,
            kind: cursor.kind,
        });
    });
}

fn change_presence(inner: &ServiceInner, connected: bool) {
    let mut state = inner.state.lock().unwrap();
    let before = state.connections > 0;
    state.connections = if connected {
        state.connections + 1
    } else {
        state.connections.saturating_sub(1)
    };
    let present = state.connections > 0;
    // Told under the lock: a quick reload must not arrive as "back, gone".
    if let Some(entry) = state.task.as_ref().filter(|_| present != before) {
        entry.handle.presence(present);
    }
}

struct ServiceConnection {
    inner: Weak<ServiceInner>,
}

impl Drop for ServiceConnection {
    fn drop(&mut self) {
        if let Some(inner) = self.inner.upgrade() {
            change_presence(&inner, false);
        }
    }
}

const WS_MESSAGE_LIMIT: usize = 64 * 1024;
const TASK_VIEW_INTERVAL: std::time::Duration = std::time::Duration::from_millis(100);
const PING_INTERVAL: std::time::Duration = std::time::Duration::from_secs(10);
/// Browsers answer every ping, so a silent one has been gone for 20 s.
const SILENCE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);
const REPLY_QUEUE: usize = 32;

pub async fn ws_handler(
    State(state): State<Arc<crate::web::shared::SharedState>>,
    Extension(auth): Extension<crate::web::auth::AuthContext>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    if !state.config.agent.enabled || crate::remote::worker::is_worker() {
        return (StatusCode::NOT_FOUND, "Not found").into_response();
    }
    if !crate::remote::gateway::same_origin(&headers) {
        return (StatusCode::FORBIDDEN, "Invalid request origin").into_response();
    }
    let service = match state.agent_service() {
        Ok(service) => service,
        Err(error) => {
            return (StatusCode::INTERNAL_SERVER_ERROR, error).into_response();
        }
    };
    ws.max_message_size(WS_MESSAGE_LIMIT)
        .max_frame_size(WS_MESSAGE_LIMIT)
        .on_upgrade(move |socket| async move {
            auth.run(serve_websocket(socket, service)).await;
        })
        .into_response()
}

type WsSink = futures::stream::SplitSink<WebSocket, Message>;

async fn serve_websocket(socket: WebSocket, service: Arc<AgentService>) {
    let (sink, stream) = socket.split();
    let _connection = service.attach();
    let (replies, reply_queue) = mpsc::channel(REPLY_QUEUE);
    // Reading does not wait for sending: "stop" has to work on a stalled line, and a
    // line that is dead must be noticed even with a send stuck in it.
    tokio::select! {
        _ = read_browser(stream, &service, replies) => {}
        _ = write_browser(sink, &service, reply_queue) => {}
    }
}

async fn read_browser(
    mut stream: futures::stream::SplitStream<WebSocket>,
    service: &AgentService,
    replies: mpsc::Sender<Value>,
) {
    while let Ok(Some(Ok(message))) = tokio::time::timeout(SILENCE_TIMEOUT, stream.next()).await {
        match message {
            Message::Text(text) => {
                if replies
                    .try_send(handle_client_text(service, &text))
                    .is_err()
                {
                    return;
                }
            }
            Message::Close(_) => return,
            _ => {}
        }
    }
}

async fn write_browser(
    mut sink: WsSink,
    service: &AgentService,
    mut replies: mpsc::Receiver<Value>,
) -> Result<(), ()> {
    let mut events = service.events();
    let snapshot = service.snapshot();
    send_json(
        &mut sink,
        serde_json::json!({
            "type": "snapshot",
            "configured": snapshot.configured,
            "task": snapshot.task,
            "target": snapshot.target,
        }),
    )
    .await?;

    let mut view_dirty = false;
    let mut view_interval = tokio::time::interval(TASK_VIEW_INTERVAL);
    // The default would make up for the ticks of a quiet time in one burst.
    view_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut ping_interval = tokio::time::interval(PING_INTERVAL);
    ping_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    loop {
        tokio::select! {
            Some(reply) = replies.recv() => send_json(&mut sink, reply).await?,
            changed = events.views.changed() => {
                changed.map_err(|_| ())?;
                view_dirty = true;
            }
            cursor = events.cursors.recv() => {
                if let Ok(cursor) = cursor {
                    let message = serde_json::json!({
                        "type": "cursor",
                        "target": cursor.target,
                        "x": cursor.x,
                        "y": cursor.y,
                        "kind": cursor.kind,
                    });
                    send_json(&mut sink, message).await?;
                }
            }
            changed = events.configured.changed() => {
                changed.map_err(|_| ())?;
                let configured = *events.configured.borrow_and_update();
                let message = serde_json::json!({"type":"config","configured":configured});
                send_json(&mut sink, message).await?;
            }
            _ = view_interval.tick(), if view_dirty => {
                view_dirty = false;
                let published = events.views.borrow_and_update().clone();
                if let Some((view, target)) = published {
                    let message = serde_json::json!({"type":"task","task":view,"target":target});
                    send_json(&mut sink, message).await?;
                }
            }
            _ = ping_interval.tick() => {
                sink.send(Message::Ping(Vec::new().into())).await.map_err(|_| ())?;
            }
        }
    }
}

async fn send_json(sink: &mut WsSink, value: Value) -> Result<(), ()> {
    let text = serde_json::to_string(&value).map_err(|_| ())?;
    sink.send(Message::Text(text.into())).await.map_err(|_| ())
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ClientMessage {
    Start { text: String, target: Value },
    Say { text: String },
    Pause,
    Resume,
    Stop,
}

fn handle_client_text(service: &AgentService, text: &str) -> Value {
    let raw = serde_json::from_str::<Value>(text);
    let id = raw
        .as_ref()
        .ok()
        .and_then(|value| value.get("id").cloned())
        .unwrap_or(Value::Null);
    let message = raw.and_then(serde_json::from_value);
    let result = match message {
        Ok(ClientMessage::Start { text, target }) => {
            validate_text(&text).and_then(|_| service.start(text, &target).map(|_| ()))
        }
        Ok(ClientMessage::Say { text }) => validate_text(&text).and_then(|_| service.say(text)),
        Ok(ClientMessage::Pause) => service.pause(),
        Ok(ClientMessage::Resume) => service.resume(),
        Ok(ClientMessage::Stop) => service.stop(),
        Err(error) => Err(ApiError::new(
            "invalid_message",
            format!("Invalid agent WebSocket message: {error}"),
        )),
    };
    match result {
        Ok(()) => serde_json::json!({"type":"reply","id":id,"ok":true}),
        Err(error) => serde_json::json!({
            "type":"reply",
            "id":id,
            "ok":false,
            "code":error.code,
            "message":error.message,
        }),
    }
}

fn validate_text(text: &str) -> Result<(), ApiError> {
    let length = text.chars().count();
    if !text.trim().is_empty() && length <= 8000 {
        Ok(())
    } else {
        Err(ApiError::new(
            "text_invalid",
            "text must be 1-8000 characters",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::{
        super::run::tests::{
            chat_response, connect_port, mock_server, soon, PortFactory, ScriptControls,
        },
        super::store::parse_patch,
        *,
    };
    use crate::apps::app::ManagedApp;
    use serde_json::json;

    fn unused_connector() -> ConnectorFactory {
        Arc::new(|_| {
            let connect: TaskConnect = Arc::new(|| {
                Box::pin(async { Err(AgentError::Connect("unused connector".into())) })
            });
            connect
        })
    }

    fn factory_connector(factory: &Arc<PortFactory>) -> ConnectorFactory {
        let factory = Arc::clone(factory);
        Arc::new(move |_| {
            let factory = Arc::clone(&factory);
            let connect: TaskConnect = Arc::new(move || {
                let factory = Arc::clone(&factory);
                Box::pin(connect_port(factory))
            });
            connect
        })
    }

    fn configured_store(base_url: &str) -> Arc<AgentStore> {
        let store = Arc::new(AgentStore::in_memory());
        let patch =
            parse_patch(&json!({"base_url":base_url,"model":"test-model","key":"secret-key"}))
                .unwrap();
        store.save(&patch).unwrap();
        store
    }

    fn service_with_connector(
        store: Arc<AgentStore>,
        apps: Option<Arc<AppsState>>,
        connector: ConnectorFactory,
    ) -> Arc<AgentService> {
        Arc::new(AgentService::with_connector(store, apps, connector))
    }

    async fn wait_task(
        service: &AgentService,
        mut matches: impl FnMut(&TaskView) -> bool,
    ) -> TaskView {
        soon(async {
            loop {
                if let Some(view) = service.snapshot().task {
                    if matches(&view) {
                        return view;
                    }
                }
                tokio::task::yield_now().await;
            }
        })
        .await
    }

    #[tokio::test]
    async fn start_is_running_at_once_second_start_is_refused_and_resume_reconnects() {
        let (base_url, _requests, server) =
            mock_server(move |_, _| vec![chat_response("move 100 100\n", 3, 1)]).await;
        let factory = Arc::new(PortFactory::new(ScriptControls::default()));
        let service = service_with_connector(
            configured_store(&base_url),
            None,
            factory_connector(&factory),
        );
        let _connection = service.attach();

        let view = service
            .start("move the pointer".into(), &json!({"desktop":true}))
            .unwrap();
        assert_eq!(view.state, TaskState::Running);
        let error = service
            .start("another task".into(), &json!({"desktop":true}))
            .unwrap_err();
        assert_eq!(error.code, "task_running");

        factory.wait_connects(1).await;
        factory.script(0).close();
        let paused = wait_task(&service, |view| {
            view.state == TaskState::Paused
                && view.reason == Some(crate::agent::task::PauseReason::Error)
        })
        .await;
        assert_eq!(paused.detail.as_deref(), Some("the application was closed"));

        service.resume().unwrap();
        factory.wait_connects(2).await;
        service.stop().unwrap();
        server.abort();
    }

    #[test]
    fn target_validation_rejects_everything_but_a_running_local_worker_app() {
        let apps = AppsState::for_test(None, Some(false));
        for (id, app_type) in [
            ("remote", AppType::RemoteApp),
            ("cli", AppType::CliApp),
            ("service", AppType::BackgroundApp),
            ("starting", AppType::DesktopApp),
            ("main-desktop", AppType::DesktopApp),
            ("worker", AppType::DesktopApp),
        ] {
            let mut app = ManagedApp::for_test(id, app_type);
            app.name = id.into();
            apps.store.add(&app).unwrap();
        }
        apps.process.testing_insert("starting", true);
        apps.process.testing_insert("main-desktop", false);
        apps.process.testing_insert("worker", true);
        let pid = apps.process.pid("worker").unwrap();
        let root = apps.process.runtime_dir("worker");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(
            root.join("endpoint.json"),
            serde_json::to_vec(&crate::remote::worker::Endpoint {
                port: 1,
                password: String::new(),
                generation: String::new(),
                supervisor: pid,
            })
            .unwrap(),
        )
        .unwrap();

        let service = service_with_connector(
            Arc::new(AgentStore::in_memory()),
            Some(apps),
            unused_connector(),
        );
        for (target, code) in [
            (json!({"app":"missing"}), "target_unknown"),
            (json!({"app":"remote"}), "target_remote"),
            (json!({"app":"cli"}), "target_cli"),
            (json!({"app":"service"}), "target_service"),
            (json!({"app":"builtin-miao"}), "target_miao"),
            (json!({"app":"starting"}), "target_not_running"),
            (json!({"app":"main-desktop"}), "target_not_worker"),
        ] {
            assert_eq!(
                service.validate_target(&target).unwrap_err().code,
                code,
                "{target}"
            );
        }
        assert_eq!(
            service.validate_target(&json!({"app":"worker"})).unwrap(),
            Target::App {
                id: "worker".into(),
                name: "worker".into()
            }
        );
        assert_eq!(
            service.validate_target(&json!({"desktop":true})).unwrap(),
            Target::Desktop
        );
        for target in [
            json!(null),
            json!({}),
            json!({"desktop":false}),
            json!({"desktop":true,"app":"worker"}),
            json!({"app":""}),
        ] {
            assert_eq!(
                service.validate_target(&target).unwrap_err().code,
                "target_invalid",
                "{target}"
            );
        }
    }

    #[tokio::test]
    async fn presence_counts_each_connection_and_only_edges_signal_the_task() {
        let service =
            service_with_connector(Arc::new(AgentStore::in_memory()), None, unused_connector());
        assert_eq!(service.connection_count(), 0);
        let first = service.attach();
        assert_eq!(service.connection_count(), 1);
        let second = service.attach();
        assert_eq!(service.connection_count(), 2);
        drop(first);
        assert_eq!(service.connection_count(), 1);
        let third = service.attach();
        assert_eq!(service.connection_count(), 2);
        drop(second);
        assert_eq!(service.connection_count(), 1);
        drop(third);
        assert_eq!(service.connection_count(), 0);
        let fourth = service.attach();
        assert_eq!(service.connection_count(), 1);
        drop(fourth);
        assert_eq!(service.connection_count(), 0);
    }
    type TestSocket = tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >;

    async fn browser_fixture(
        enabled: bool,
    ) -> (
        Arc<crate::web::shared::SharedState>,
        Arc<AgentService>,
        Arc<PortFactory>,
        tokio::task::JoinHandle<()>,
    ) {
        let (base_url, _requests, model_server) =
            mock_server(move |_, _| vec![chat_response("move 100 100\n", 3, 1)]).await;
        let store = configured_store(&base_url);
        let factory = Arc::new(PortFactory::new(ScriptControls::default()));
        let service = service_with_connector(Arc::clone(&store), None, factory_connector(&factory));
        let mut config = crate::config::Config::default();
        config.agent.enabled = enabled;
        config.http.basic_auth_enabled = false;
        let (input_tx, _) = tokio::sync::mpsc::unbounded_channel();
        let state = Arc::new(crate::web::shared::SharedState::new(
            config.clone(),
            crate::config::ui::UiConfig::from_env(&config),
            input_tx,
            Arc::new(crate::runtime_settings::RuntimeSettings::new(&config)),
            None,
            Some(false),
        ));
        state.set_agent_store(store);
        state.set_agent_service(Arc::clone(&service));
        (state, service, factory, model_server)
    }

    fn browser_router(state: Arc<crate::web::shared::SharedState>) -> axum::Router {
        axum::Router::new()
            .route("/api/agent/ws", axum::routing::get(ws_handler))
            .layer(axum::middleware::from_fn_with_state(
                Arc::clone(&state),
                crate::web::auth::middleware,
            ))
            .with_state(state)
    }

    async fn listen(app: axum::Router) -> (String, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (format!("ws://{address}/api/agent/ws"), server)
    }

    async fn connect_browser(url: &str) -> TestSocket {
        let (socket, _) = tokio_tungstenite::connect_async(url).await.unwrap();
        socket
    }

    async fn raw_client_json(socket: &mut TestSocket) -> Value {
        loop {
            match socket.next().await {
                Some(Ok(tokio_tungstenite::tungstenite::Message::Text(text))) => {
                    return serde_json::from_str(text.as_str()).unwrap();
                }
                Some(Ok(tokio_tungstenite::tungstenite::Message::Ping(_)))
                | Some(Ok(tokio_tungstenite::tungstenite::Message::Pong(_))) => {}
                other => panic!("unexpected browser WebSocket frame: {other:?}"),
            }
        }
    }

    async fn client_json(socket: &mut TestSocket) -> Value {
        soon(raw_client_json(socket)).await
    }

    async fn send_client_json(socket: &mut TestSocket, value: Value) {
        socket
            .send(tokio_tungstenite::tungstenite::Message::Text(
                value.to_string().into(),
            ))
            .await
            .unwrap();
    }

    async fn wait_client_message(socket: &mut TestSocket, kind: &str) -> Value {
        soon(async {
            loop {
                let message = raw_client_json(socket).await;
                if message["type"] == kind {
                    return message;
                }
            }
        })
        .await
    }

    async fn wait_connection_count(service: &AgentService, count: usize) {
        soon(async {
            while service.connection_count() != count {
                tokio::task::yield_now().await;
            }
        })
        .await
    }

    async fn handshake_status(url: &str, origin: Option<&str>) -> StatusCode {
        let url = url.replacen("ws://", "http://", 1);
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let mut request = client
            .get(url)
            .header("connection", "upgrade")
            .header("upgrade", "websocket")
            .header("sec-websocket-version", "13")
            .header("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ==");
        if let Some(origin) = origin {
            request = request.header("origin", origin);
        }
        request.send().await.unwrap().status()
    }

    #[tokio::test]
    async fn websocket_snapshot_replies_tasks_config_and_two_connection_presence() {
        let (state, service, _factory, model_server) = browser_fixture(true).await;
        let (url, server) = listen(browser_router(state.clone())).await;
        let mut first = connect_browser(&url).await;
        let snapshot = client_json(&mut first).await;
        assert_eq!(snapshot["type"], "snapshot");
        assert_eq!(snapshot["configured"], true);
        assert!(snapshot["task"].is_null());
        assert!(snapshot["target"].is_null());
        assert!(!snapshot.to_string().contains("secret-key"));

        send_client_json(
            &mut first,
            json!({"type":"start","id":"empty","text":" \n","target":{"desktop":true}}),
        )
        .await;
        let reply = wait_client_message(&mut first, "reply").await;
        assert_eq!(reply["id"], "empty");
        assert_eq!(reply["ok"], false);
        assert_eq!(reply["code"], "text_invalid");

        send_client_json(&mut first, json!({"type":"pause","id":"pause"})).await;
        let reply = wait_client_message(&mut first, "reply").await;
        assert_eq!(reply["id"], "pause");
        assert_eq!(reply["code"], "no_task");

        send_client_json(
            &mut first,
            json!({"type":"start","id":7,"text":"move the pointer","target":{"desktop":true}}),
        )
        .await;
        let reply = wait_client_message(&mut first, "reply").await;
        assert_eq!(reply["id"], 7);
        assert_eq!(reply["ok"], true);
        send_client_json(
            &mut first,
            json!({"type":"start","id":8,"text":"again","target":{"desktop":true}}),
        )
        .await;
        let reply = wait_client_message(&mut first, "reply").await;
        assert_eq!(reply["id"], 8);
        assert_eq!(reply["code"], "task_running");

        let task = wait_client_message(&mut first, "task").await;
        assert_eq!(task["task"]["state"], "running");
        assert_eq!(task["task"]["request"], "move the pointer");
        assert_eq!(task["target"], json!({"desktop":true}));

        let response = crate::agent::api::config_put(
            State(Arc::clone(&state)),
            axum::Json(json!({"model":""})),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let config = wait_client_message(&mut first, "config").await;
        assert_eq!(config, json!({"type":"config","configured":false}));

        let mut second = connect_browser(&url).await;
        let snapshot = client_json(&mut second).await;
        assert_eq!(snapshot["target"], json!({"desktop":true}));
        assert_eq!(snapshot["task"]["request"], "move the pointer");
        wait_connection_count(&service, 2).await;
        drop(first);
        wait_connection_count(&service, 1).await;
        drop(second);
        wait_connection_count(&service, 0).await;
        let mut third = connect_browser(&url).await;
        client_json(&mut third).await;
        wait_connection_count(&service, 1).await;

        service.stop().unwrap();
        wait_task(&service, |view| view.state == TaskState::Stopped).await;
        send_client_json(&mut third, json!({"type":"say","id":9,"text":"more"})).await;
        let reply = wait_client_message(&mut third, "reply").await;
        assert_eq!(reply["code"], "task_ended");
        drop(third);
        server.abort();
        model_server.abort();
    }

    #[tokio::test]
    async fn slow_client_still_receives_the_newest_task_view() {
        let (state, service, _factory, model_server) = browser_fixture(true).await;
        let (url, server) = listen(browser_router(state)).await;
        let mut socket = connect_browser(&url).await;
        client_json(&mut socket).await;
        service
            .start("move the pointer".into(), &json!({"desktop":true}))
            .unwrap();
        let mut view = service.snapshot().task.unwrap();
        // The runner's own forwards would race these synthetic revisions. The
        // socket path under test only needs the service-side watch channel.
        service.stop().unwrap();
        service.inner.state.lock().unwrap().task = None;
        for revision in 100..180 {
            view.revision = revision;
            service
                .inner
                .views
                .send_replace(Some((view.clone(), json!({"desktop":true}))));
        }

        let newest = soon(async {
            loop {
                let message = raw_client_json(&mut socket).await;
                if message["type"] == "task" && message["task"]["revision"] == 179 {
                    return message;
                }
            }
        })
        .await;
        assert_eq!(newest["task"]["revision"], 179);

        server.abort();
        model_server.abort();
    }

    #[tokio::test]
    async fn websocket_rejects_foreign_origins_and_is_absent_when_disabled() {
        let (state, _service, _factory, model_server) = browser_fixture(true).await;
        let (url, server) = listen(browser_router(state)).await;
        assert_eq!(
            handshake_status(&url, Some("http://foreign.example")).await,
            StatusCode::FORBIDDEN
        );
        server.abort();
        model_server.abort();

        let (state, _service, _factory, model_server) = browser_fixture(false).await;
        let (url, server) = listen(browser_router(state)).await;
        assert_eq!(handshake_status(&url, None).await, StatusCode::NOT_FOUND);
        server.abort();
        model_server.abort();
    }

    #[tokio::test]
    async fn views_after_a_quiet_time_are_not_sent_in_a_burst() {
        let (state, service, _factory, model_server) = browser_fixture(true).await;
        let (url, server) = listen(browser_router(state)).await;
        let mut socket = connect_browser(&url).await;
        client_json(&mut socket).await;
        service
            .start("move the pointer".into(), &json!({"desktop":true}))
            .unwrap();
        let mut view = service.snapshot().task.unwrap();
        service.stop().unwrap();
        service.inner.state.lock().unwrap().task = None;
        tokio::time::sleep(std::time::Duration::from_millis(600)).await;

        let sent_from = std::time::Instant::now();
        let mut received = 0u32;
        for revision in 1000..1100 {
            view.revision = revision;
            service
                .inner
                .views
                .send_replace(Some((view.clone(), json!({"desktop":true}))));
            let quick = std::time::Duration::from_millis(3);
            if let Ok(message) = tokio::time::timeout(quick, raw_client_json(&mut socket)).await {
                received += u32::from(message["task"]["revision"].as_u64() >= Some(1000));
            }
        }
        let allowed = sent_from.elapsed().as_millis() as u32 / 100 + 2;
        assert!(received <= allowed, "{received} views, {allowed} allowed");
        server.abort();
        model_server.abort();
    }

    /// A line that no longer takes data must not keep "stop" from working.
    #[tokio::test]
    async fn commands_work_while_the_browser_does_not_read() {
        let (state, service, _factory, model_server) = browser_fixture(true).await;
        let (url, server) = listen(browser_router(state)).await;
        let mut socket = connect_browser(&url).await;
        client_json(&mut socket).await;
        service
            .start("move the pointer".into(), &json!({"desktop":true}))
            .unwrap();
        let filler = "x".repeat(8 * 1024 * 1024);
        for _ in 0..4 {
            service
                .inner
                .cursors
                .send(CursorNotice {
                    target: Value::String(filler.clone()),
                    x: 0.0,
                    y: 0.0,
                    kind: crate::agent::task::CursorKind::Moving,
                })
                .unwrap();
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        send_client_json(&mut socket, json!({"type":"stop"})).await;
        wait_task(&service, |view| view.state == TaskState::Stopped).await;
        server.abort();
        model_server.abort();
    }
}
