use super::{
    local::LocalPort,
    port::{
        cursor_position, AcquireOutcome, AgentError, AgentEvents, AgentLease, AgentPortEvent,
        EventHub, LeaseLifetime, CONNECT_TIMEOUT, RENEW_INTERVAL, REQUEST_TIMEOUT,
    },
    protocol::{
        self, ClientMessage, Exact, PictureHeader, ServerMessage, CLIENT_MESSAGE_LIMIT,
        WORKER_MESSAGE_LIMIT,
    },
};
use crate::{
    compositor::{
        agent_seat::{ActionResult, AgentAction},
        observer::{NormalizedRect, Picture},
    },
    remote::worker::Endpoint,
    web::SharedState,
};
use axum::{
    body::Body,
    extract::{FromRequestParts, State, WebSocketUpgrade},
    http::{header, HeaderMap, Request, StatusCode},
    response::{IntoResponse, Response},
};
use base64::Engine;
use futures::{SinkExt, StreamExt};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, Weak,
    },
};
use tokio::{
    net::TcpStream,
    sync::{mpsc, oneshot, Notify, OwnedSemaphorePermit, Semaphore},
    task::JoinHandle,
};
use tokio_tungstenite::{
    tungstenite::{client::IntoClientRequest, Message as ClientWsMessage},
    MaybeTlsStream, WebSocketStream,
};

pub fn endpoint_access_status(headers: &HeaderMap, worker: bool) -> Result<(), StatusCode> {
    if !worker {
        return Err(StatusCode::NOT_FOUND);
    }
    if headers.contains_key(header::ORIGIN) || headers.contains_key("x-ivnc-remote") {
        return Err(StatusCode::FORBIDDEN);
    }
    Ok(())
}

pub async fn handler(State(state): State<Arc<SharedState>>, request: Request<Body>) -> Response {
    if let Err(status) =
        endpoint_access_status(request.headers(), crate::remote::worker::is_worker())
    {
        return status.into_response();
    }
    if request.uri().query() == Some("title") {
        let title = tokio::task::spawn_blocking(move || state.observer.app_window_title())
            .await
            .ok()
            .flatten();
        return axum::Json(title).into_response();
    }
    let (mut parts, _) = request.into_parts();
    let ws = match WebSocketUpgrade::from_request_parts(&mut parts, &state).await {
        Ok(ws) => ws,
        Err(rejection) => return rejection.into_response(),
    };
    ws.max_message_size(WORKER_MESSAGE_LIMIT)
        .max_frame_size(WORKER_MESSAGE_LIMIT)
        .write_buffer_size(0)
        .on_upgrade(move |socket| serve(socket, state))
}

pub(super) async fn window_title(client: &reqwest::Client, endpoint: Endpoint) -> Option<String> {
    let response = client
        .get(format!(
            "http://127.0.0.1:{}/internal/agent?title",
            endpoint.port
        ))
        .basic_auth("worker", Some(endpoint.password))
        .send()
        .await
        .ok()?;
    if response.status() != StatusCode::OK
        || response.content_length()? > WORKER_MESSAGE_LIMIT as u64
    {
        return None;
    }
    response.json().await.ok()
}

const FETCH_BUSY: &str = "fetch_busy";

enum Outbound {
    Changed(String),
    Text(String),
    Picture {
        bytes: Vec<u8>,
        _permit: OwnedSemaphorePermit,
    },
}

#[derive(Default)]
struct OutboundState {
    priority: VecDeque<Outbound>,
    normal: VecDeque<Outbound>,
    closed: bool,
}

struct OutboundQueue {
    state: Mutex<OutboundState>,
    notify: Notify,
    #[cfg(test)]
    writer_gate: Option<Arc<tests::WriterGate>>,
}

impl OutboundQueue {
    fn new() -> Self {
        Self {
            state: Mutex::new(OutboundState::default()),
            notify: Notify::new(),
            #[cfg(test)]
            writer_gate: None,
        }
    }

    fn push(&self, outbound: Outbound, priority: bool) -> Result<(), ()> {
        let mut state = self.state.lock().unwrap();
        if state.closed {
            return Err(());
        }
        if let Outbound::Changed(_) = outbound {
            state
                .normal
                .retain(|queued| !matches!(queued, Outbound::Changed(_)));
            state.normal.push_back(outbound);
        } else if priority {
            state.priority.push_back(outbound);
        } else {
            state.normal.push_back(outbound);
        }
        drop(state);
        self.notify.notify_one();
        Ok(())
    }

    fn close(&self) {
        let mut state = self.state.lock().unwrap();
        state.closed = true;
        state.priority.clear();
        state.normal.clear();
        drop(state);
        self.notify.notify_one();
    }

    fn finish(&self) {
        let mut state = self.state.lock().unwrap();
        state.closed = true;
        drop(state);
        self.notify.notify_one();
    }

    async fn next(&self) -> Option<Outbound> {
        loop {
            #[cfg(test)]
            if let Some(gate) = &self.writer_gate {
                gate.wait().await;
            }
            {
                let mut state = self.state.lock().unwrap();
                if let Some(outbound) = state.priority.pop_front() {
                    return Some(outbound);
                }
                if let Some(outbound) = state.normal.pop_front() {
                    return Some(outbound);
                }
                if state.closed {
                    return None;
                }
            }
            self.notify.notified().await;
        }
    }
}

struct ServerShared {
    local: Arc<LocalPort>,
    lease: tokio::sync::Mutex<Option<AgentLease>>,
    acts: Mutex<HashMap<u64, u64>>,
    fetches: Arc<Semaphore>,
    outbound: OutboundQueue,
    close: Notify,
}

impl ServerShared {
    fn close(&self) {
        self.outbound.close();
        self.close.notify_one();
    }

    async fn forget_lease(&self, id: u64) {
        let mut lease = self.lease.lock().await;
        if lease.as_ref().is_some_and(|lease| lease.id() == id) {
            lease.take();
        }
    }

    fn answer(&self, message: ServerMessage) {
        if encode_and_push(self, message, true).is_err() {
            self.close();
        }
    }
}

fn encode_and_push(
    shared: &ServerShared,
    message: ServerMessage,
    priority: bool,
) -> Result<(), ()> {
    let text = protocol::text(&message).map_err(|_| ())?;
    shared.outbound.push(Outbound::Text(text), priority)
}

async fn socket_writer(
    mut sink: futures::stream::SplitSink<axum::extract::ws::WebSocket, axum::extract::ws::Message>,
    shared: Arc<ServerShared>,
) {
    loop {
        let Some(outbound) = shared.outbound.next().await else {
            break;
        };
        let (message, permit) = match outbound {
            Outbound::Changed(text) | Outbound::Text(text) => {
                (axum::extract::ws::Message::Text(text.into()), None)
            }
            Outbound::Picture { bytes, _permit } => (
                axum::extract::ws::Message::Binary(bytes.into()),
                Some(_permit),
            ),
        };
        if sink.send(message).await.is_err() {
            shared.close();
            return;
        }
        drop(permit);
    }
    let _ = sink.send(axum::extract::ws::Message::Close(None)).await;
}

async fn forward_server_events(shared: Arc<ServerShared>, mut events: AgentEvents) {
    while let Some(event) = events.recv().await {
        match event {
            AgentPortEvent::Changed(update) => {
                let message = ServerMessage::changed(&update);
                let Ok(text) = protocol::text(&message) else {
                    shared.close();
                    return;
                };
                if shared
                    .outbound
                    .push(Outbound::Changed(text), false)
                    .is_err()
                {
                    shared.close();
                    return;
                }
            }
            AgentPortEvent::Result { command, result } => {
                let id = shared
                    .acts
                    .lock()
                    .unwrap()
                    .remove(&command)
                    .unwrap_or_default();
                shared.answer(ServerMessage::Result {
                    id,
                    command,
                    result,
                });
            }
            AgentPortEvent::Preempted {
                lease,
                command,
                escape,
            } => {
                shared.forget_lease(lease).await;
                shared.answer(ServerMessage::Preempted {
                    lease,
                    command,
                    escape,
                });
            }
            AgentPortEvent::StopRequested => shared.answer(ServerMessage::StopRequested),
            AgentPortEvent::LeaseEnded { lease, reason } => {
                shared.forget_lease(lease).await;
                shared.answer(ServerMessage::LeaseEnded { lease, reason });
            }
            AgentPortEvent::Cursor { .. } => {
                // The client derives the cursor when it sends the action.
            }
            AgentPortEvent::Closed => {
                let _ = shared.lease.lock().await.take();
                shared.answer(ServerMessage::Closed);
            }
        }
    }
    shared.outbound.finish();
}

pub async fn serve(socket: axum::extract::ws::WebSocket, state: Arc<SharedState>) {
    serve_queue(socket, state, OutboundQueue::new()).await;
}

async fn serve_queue(
    socket: axum::extract::ws::WebSocket,
    state: Arc<SharedState>,
    outbound: OutboundQueue,
) {
    let (local, events) =
        LocalPort::new_passive(state.agent_sender.clone(), state.observer.clone());
    let shared = Arc::new(ServerShared {
        local: Arc::new(local),
        lease: tokio::sync::Mutex::new(None),
        acts: Mutex::new(HashMap::new()),
        fetches: Arc::new(Semaphore::new(2)),
        outbound,
        close: Notify::new(),
    });
    let (sink, mut stream) = socket.split();
    let mut tasks = tokio::task::JoinSet::new();
    tasks.spawn(socket_writer(sink, Arc::clone(&shared)));
    tasks.spawn(forward_server_events(Arc::clone(&shared), events));

    loop {
        let message = tokio::select! {
            _ = shared.close.notified() => break,
            message = stream.next() => message,
        };
        let Some(message) = message else {
            break;
        };
        let Ok(message) = message else {
            break;
        };
        match message {
            axum::extract::ws::Message::Text(text) => {
                if text.len() > WORKER_MESSAGE_LIMIT {
                    shared.close();
                    break;
                }
                let request = serde_json::from_str::<ClientMessage>(&text);
                let Ok(request) = request else {
                    shared.close();
                    break;
                };
                if matches!(&request, ClientMessage::Fetch { .. }) {
                    tasks.spawn(handle_request(Arc::clone(&shared), request));
                } else {
                    handle_request(Arc::clone(&shared), request).await;
                }
            }
            axum::extract::ws::Message::Binary(_) => {
                shared.close();
                break;
            }
            axum::extract::ws::Message::Close(_) => break,
            axum::extract::ws::Message::Ping(_) | axum::extract::ws::Message::Pong(_) => {}
        }
    }

    if shared.lease.lock().await.take().is_some() {
        let _ = shared.local.release().await;
    }
    shared.close();
    tasks.abort_all();
}

async fn handle_request(shared: Arc<ServerShared>, request: ClientMessage) {
    match request {
        ClientMessage::Acquire { id } => {
            let already_leased = shared.lease.lock().await.is_some();
            let answer = if already_leased {
                ServerMessage::AcquireResult { id, lease: None }
            } else {
                match shared.local.acquire().await {
                    Ok(AcquireOutcome::Acquired(lease)) => {
                        let lease_id = lease.id();
                        *shared.lease.lock().await = Some(lease);
                        ServerMessage::AcquireResult {
                            id,
                            lease: Some(lease_id),
                        }
                    }
                    Ok(AcquireOutcome::Busy) => ServerMessage::AcquireResult { id, lease: None },
                    Err(error) => ServerMessage::Error {
                        id,
                        error: error.to_string(),
                    },
                }
            };
            shared.answer(answer);
        }
        ClientMessage::Renew { id } => match shared.local.renew().await {
            Ok(()) => shared.answer(ServerMessage::RenewResult { id }),
            Err(error) => shared.answer(ServerMessage::Error {
                id,
                error: error.to_string(),
            }),
        },
        ClientMessage::Release { id } => {
            if shared.lease.lock().await.take().is_none() {
                shared.answer(ServerMessage::Error {
                    id,
                    error: "no_lease".into(),
                });
                return;
            }
            match shared.local.release().await {
                Ok(()) => shared.answer(ServerMessage::ReleaseResult { id }),
                Err(error) => shared.answer(ServerMessage::Error {
                    id,
                    error: error.to_string(),
                }),
            }
        }
        ClientMessage::Act {
            id,
            lease,
            command,
            frame,
            focus,
            action,
        } => {
            let lease_guard = shared.lease.lock().await;
            let current = lease_guard.as_ref().map(AgentLease::id);
            drop(lease_guard);
            if current != Some(lease) {
                shared.answer(ServerMessage::Error {
                    id,
                    error: "lease_ended".into(),
                });
                return;
            }
            shared.acts.lock().unwrap().insert(command, id);
            if let Err(error) = shared.local.act(command, frame, focus, action).await {
                shared.acts.lock().unwrap().remove(&command);
                shared.answer(ServerMessage::Error {
                    id,
                    error: error.to_string(),
                });
            }
        }
        ClientMessage::Fetch {
            id,
            max_side,
            region,
            exact,
        } => {
            let permit = shared.fetches.clone().try_acquire_owned();
            let Ok(permit) = permit else {
                shared.answer(ServerMessage::Error {
                    id,
                    error: FETCH_BUSY.into(),
                });
                return;
            };
            let picture = match exact {
                Some(exact) => shared.local.fetch_exact(exact).await,
                None => shared.local.fetch(max_side, region).await,
            };
            match picture {
                Ok(picture) => match protocol::encode_picture(id, &picture) {
                    Ok(bytes) => {
                        if shared
                            .outbound
                            .push(
                                Outbound::Picture {
                                    bytes,
                                    _permit: permit,
                                },
                                false,
                            )
                            .is_err()
                        {
                            shared.close();
                        }
                    }
                    Err(error) => shared.answer(ServerMessage::Error { id, error }),
                },
                Err(error) => {
                    shared.answer(ServerMessage::Error {
                        id,
                        error: error.to_string(),
                    });
                }
            }
        }
    }
}

type ClientSocket = WebSocketStream<MaybeTlsStream<TcpStream>>;

enum ClientOutbound {
    Text(String),
    Close,
}

enum PendingRequest {
    Acquire(oneshot::Sender<Result<AcquireOutcome, AgentError>>),
    Renew(oneshot::Sender<Result<(), AgentError>>),
    Release(oneshot::Sender<Result<(), AgentError>>),
    Fetch(oneshot::Sender<Result<Picture, AgentError>>),
}

struct ClientLease {
    id: u64,
    lifetime: Arc<LeaseLifetime>,
    ending: bool,
    renewal: JoinHandle<()>,
}

#[derive(Default)]
struct ClientState {
    next_id: u64,
    lease: Option<ClientLease>,
    pending: HashMap<u64, PendingRequest>,
    acts_by_command: HashMap<u64, u64>,
    acts_by_request: HashMap<u64, u64>,
    late: HashSet<u64>,
}

struct EndpointCheck {
    id: String,
    generation: String,
}

struct ClientInner {
    outbound: mpsc::UnboundedSender<ClientOutbound>,
    hub: Arc<EventHub>,
    state: Mutex<ClientState>,
    open: AtomicBool,
    close: Notify,
    endpoint: Option<EndpointCheck>,
    request_timeout: std::time::Duration,
}

pub struct WorkerPort {
    inner: Arc<ClientInner>,
}

impl WorkerPort {
    pub async fn acquire(&self) -> Result<AcquireOutcome, AgentError> {
        self.check_generation()?;
        if self.inner.state.lock().unwrap().lease.is_some() {
            return Ok(AcquireOutcome::Busy);
        }
        let (id, receiver) = self.register(PendingRequest::Acquire)?;
        self.send_message(ClientMessage::Acquire { id }, id)?;
        wait_response(&self.inner, id, receiver).await
    }

    pub async fn renew(&self) -> Result<(), AgentError> {
        self.lease_id()?;
        self.check_generation()?;
        let (id, receiver) = self.register(PendingRequest::Renew)?;
        self.send_message(ClientMessage::Renew { id }, id)?;
        wait_response(&self.inner, id, receiver).await
    }

    pub async fn release(&self) -> Result<(), AgentError> {
        self.lease_id()?;
        mark_lease_ending(&self.inner);
        let (id, receiver) = self.register(PendingRequest::Release)?;
        self.send_message(ClientMessage::Release { id }, id)?;
        wait_response(&self.inner, id, receiver).await
    }

    pub async fn act(
        &self,
        command: u64,
        frame: u64,
        focus: Option<uuid::Uuid>,
        action: AgentAction,
    ) -> Result<(), AgentError> {
        let lease = self.lease_id()?;
        let id = self.next_id();
        if id == 0 {
            return Err(AgentError::ConnectionLost);
        }
        {
            let mut state = self.inner.state.lock().unwrap();
            if !self.inner.open.load(Ordering::Acquire) {
                return Err(AgentError::ConnectionLost);
            }
            if state.acts_by_command.contains_key(&command) {
                return Err(AgentError::Protocol("duplicate command".into()));
            }
            state.acts_by_command.insert(command, id);
            state.acts_by_request.insert(id, command);
        }
        let message = ClientMessage::Act {
            id,
            lease,
            command,
            frame,
            focus,
            action: action.clone(),
        };
        if let Err(error) = self.send_message(message, id) {
            // Losing the connection meanwhile has already reported a result.
            return match remove_act(&self.inner, id) {
                Some(_) => Err(error),
                None => Ok(()),
            };
        }
        if let Some((x, y)) = cursor_position(&action) {
            self.inner.hub.emit(AgentPortEvent::Cursor { x, y });
        }
        Ok(())
    }

    pub async fn fetch(
        &self,
        max_side: u32,
        region: Option<NormalizedRect>,
    ) -> Result<Picture, AgentError> {
        self.request_picture(max_side, region, None).await
    }

    pub async fn fetch_exact(&self, max_side: u32, exact: Exact) -> Result<Picture, AgentError> {
        self.request_picture(max_side, Some(protocol::WHOLE), Some(exact))
            .await
    }

    async fn request_picture(
        &self,
        max_side: u32,
        region: Option<NormalizedRect>,
        exact: Option<Exact>,
    ) -> Result<Picture, AgentError> {
        // A worker runs two fetches at once and turns the next one away. An
        // abandoned one counts until it is encoded, so only the worker knows
        // when there is room again.
        let give_up = tokio::time::Instant::now() + self.inner.request_timeout;
        loop {
            self.lease_id()?;
            let (id, receiver) = self.register(PendingRequest::Fetch)?;
            self.send_message(
                ClientMessage::Fetch {
                    id,
                    max_side,
                    region,
                    exact,
                },
                id,
            )?;
            match wait_response(&self.inner, id, receiver).await {
                Err(AgentError::Server(error))
                    if error == FETCH_BUSY && tokio::time::Instant::now() < give_up =>
                {
                    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                }
                result => return result,
            }
        }
    }

    fn register<T>(
        &self,
        pending: impl FnOnce(oneshot::Sender<Result<T, AgentError>>) -> PendingRequest,
    ) -> Result<(u64, oneshot::Receiver<Result<T, AgentError>>), AgentError> {
        let (sender, receiver) = oneshot::channel();
        let mut state = self.inner.state.lock().unwrap();
        if !self.inner.open.load(Ordering::Acquire) {
            return Err(AgentError::ConnectionLost);
        }
        state.next_id += 1;
        let id = state.next_id;
        state.pending.insert(id, pending(sender));
        drop(state);
        Ok((id, receiver))
    }

    fn next_id(&self) -> u64 {
        let mut state = self.inner.state.lock().unwrap();
        if !self.inner.open.load(Ordering::Acquire) {
            return 0;
        }
        state.next_id += 1;
        state.next_id
    }

    fn send_message(&self, message: ClientMessage, rollback: u64) -> Result<(), AgentError> {
        self.ensure_open()?;
        let text = protocol::text(&message).map_err(AgentError::Protocol)?;
        if self
            .inner
            .outbound
            .send(ClientOutbound::Text(text))
            .is_err()
        {
            self.inner.state.lock().unwrap().pending.remove(&rollback);
            return Err(AgentError::ConnectionLost);
        }
        Ok(())
    }

    fn ensure_open(&self) -> Result<(), AgentError> {
        if self.inner.open.load(Ordering::Acquire) {
            Ok(())
        } else {
            Err(AgentError::ConnectionLost)
        }
    }

    fn lease_id(&self) -> Result<u64, AgentError> {
        self.ensure_open()?;
        self.inner
            .state
            .lock()
            .unwrap()
            .lease
            .as_ref()
            .filter(|lease| !lease.ending && lease.lifetime.active())
            .map(|lease| lease.id)
            .ok_or(AgentError::NoLease)
    }

    fn check_generation(&self) -> Result<(), AgentError> {
        if generation_valid(&self.inner) {
            Ok(())
        } else {
            connection_lost(&self.inner);
            Err(AgentError::ConnectionLost)
        }
    }
}

impl Drop for WorkerPort {
    fn drop(&mut self) {
        connection_lost(&self.inner);
    }
}

async fn wait_response<T>(
    inner: &Arc<ClientInner>,
    id: u64,
    receiver: oneshot::Receiver<Result<T, AgentError>>,
) -> Result<T, AgentError> {
    let _guard = PendingGuard::new(Arc::downgrade(inner), id);
    match tokio::time::timeout(inner.request_timeout, receiver).await {
        Ok(Ok(result)) => result,
        Ok(Err(_)) => Err(AgentError::ConnectionLost),
        Err(_) => Err(AgentError::Timeout),
    }
}

struct PendingGuard {
    inner: Weak<ClientInner>,
    id: u64,
}

impl PendingGuard {
    fn new(inner: Weak<ClientInner>, id: u64) -> Self {
        Self { inner, id }
    }
}

impl Drop for PendingGuard {
    fn drop(&mut self) {
        let Some(inner) = self.inner.upgrade() else {
            return;
        };
        let mut state = inner.state.lock().unwrap();
        if state.pending.remove(&self.id).is_some() {
            state.late.insert(self.id);
        }
    }
}

fn remove_act(inner: &Arc<ClientInner>, request: u64) -> Option<u64> {
    let mut state = inner.state.lock().unwrap();
    let command = state.acts_by_request.remove(&request)?;
    state.acts_by_command.remove(&command);
    Some(command)
}

fn mark_lease_ending(inner: &Arc<ClientInner>) {
    if let Some(lease) = inner.state.lock().unwrap().lease.as_mut() {
        lease.ending = true;
    }
}

fn take_lease(inner: &Arc<ClientInner>) -> Option<ClientLease> {
    let lease = inner.state.lock().unwrap().lease.take()?;
    lease.lifetime.finish();
    lease.renewal.abort();
    Some(lease)
}

/// Finishes what belonged to `lease`, unless a newer lease has replaced it.
fn lease_ended(inner: &Arc<ClientInner>, lease: u64) {
    let replaced = inner
        .state
        .lock()
        .unwrap()
        .lease
        .as_ref()
        .is_some_and(|current| current.id != lease);
    if !replaced {
        fail_lease_commands(inner, false);
        let _ = take_lease(inner);
    }
}

fn fail_lease_commands(inner: &Arc<ClientInner>, unknown: bool) {
    let acts = {
        let mut state = inner.state.lock().unwrap();
        let acts: Vec<u64> = state.acts_by_command.keys().copied().collect();
        state.acts_by_command.clear();
        state.acts_by_request.clear();
        acts
    };
    for command in acts {
        inner.hub.emit(AgentPortEvent::Result {
            command,
            result: if unknown {
                ActionResult::Unknown
            } else {
                ActionResult::Rejected("lease_ended".into())
            },
        });
    }
}

fn connection_lost(inner: &Arc<ClientInner>) {
    if !inner.open.swap(false, Ordering::AcqRel) {
        return;
    }
    let _ = inner.outbound.send(ClientOutbound::Close);
    let _ = take_lease(inner);
    let pending: Vec<PendingRequest> = {
        let mut state = inner.state.lock().unwrap();
        state.pending.drain().map(|(_, pending)| pending).collect()
    };
    for pending in pending {
        match pending {
            PendingRequest::Acquire(sender) => {
                let _ = sender.send(Err(AgentError::ConnectionLost));
            }
            PendingRequest::Renew(sender) | PendingRequest::Release(sender) => {
                let _ = sender.send(Err(AgentError::ConnectionLost));
            }
            PendingRequest::Fetch(sender) => {
                let _ = sender.send(Err(AgentError::ConnectionLost));
            }
        }
    }
    fail_lease_commands(inner, true);
    inner.hub.emit(AgentPortEvent::Closed);
    inner.hub.close();
    inner.close.notify_one();
}

fn generation_valid(inner: &Arc<ClientInner>) -> bool {
    let Some(check) = &inner.endpoint else {
        return true;
    };
    crate::remote::worker::endpoint(&check.id)
        .is_ok_and(|endpoint| endpoint.generation == check.generation)
}

async fn client_writer(
    mut sink: futures::stream::SplitSink<ClientSocket, ClientWsMessage>,
    mut receiver: mpsc::UnboundedReceiver<ClientOutbound>,
    inner: Arc<ClientInner>,
) {
    while let Some(outbound) = receiver.recv().await {
        let failed = match outbound {
            ClientOutbound::Text(text) => {
                sink.send(ClientWsMessage::Text(text.into())).await.is_err()
            }
            ClientOutbound::Close => {
                let _ = sink.send(ClientWsMessage::Close(None)).await;
                return;
            }
        };
        if failed {
            connection_lost(&inner);
            return;
        }
    }
    connection_lost(&inner);
}

async fn client_reader(
    mut stream: futures::stream::SplitStream<ClientSocket>,
    inner: Arc<ClientInner>,
) {
    loop {
        let message = tokio::select! {
            _ = inner.close.notified() => break,
            message = stream.next() => message,
        };
        let Some(message) = message else {
            break;
        };
        let Ok(message) = message else {
            break;
        };
        let malformed = match message {
            ClientWsMessage::Text(text) => {
                text.len() > CLIENT_MESSAGE_LIMIT || handle_server_text(&inner, &text).is_err()
            }
            ClientWsMessage::Binary(bytes) => {
                bytes.len() > CLIENT_MESSAGE_LIMIT || handle_picture(&inner, &bytes).is_err()
            }
            ClientWsMessage::Close(_) => break,
            ClientWsMessage::Ping(_) | ClientWsMessage::Pong(_) | ClientWsMessage::Frame(_) => {
                false
            }
        };
        if malformed {
            break;
        }
    }
    connection_lost(&inner);
}

enum Answer {
    Pending(PendingRequest),
    Late,
}

fn take_answer(inner: &Arc<ClientInner>, id: u64) -> Result<Answer, String> {
    let mut state = inner.state.lock().unwrap();
    if let Some(pending) = state.pending.remove(&id) {
        return Ok(Answer::Pending(pending));
    }
    if state.late.remove(&id) {
        return Ok(Answer::Late);
    }
    if id == 0 || id > state.next_id {
        Err("answer without a request".into())
    } else {
        Err("duplicate answer".into())
    }
}

fn act_answer_is_valid(inner: &Arc<ClientInner>, id: u64) -> bool {
    let state = inner.state.lock().unwrap();
    id != 0 && id <= state.next_id
}

fn handle_server_text(inner: &Arc<ClientInner>, text: &str) -> Result<(), String> {
    let message: ServerMessage =
        serde_json::from_str(text).map_err(|_| "invalid server message".to_string())?;
    match message {
        ServerMessage::AcquireResult { id, lease } => {
            let answer = take_answer(inner, id)?;
            if matches!(answer, Answer::Late) {
                if lease.is_some() {
                    let inner = Arc::clone(inner);
                    tokio::spawn(async move {
                        let _ = send_release(&inner).await;
                    });
                }
                return Ok(());
            }
            let Answer::Pending(PendingRequest::Acquire(sender)) = answer else {
                return Err("answer type does not match its request".into());
            };
            let outcome = if let Some(lease_id) = lease {
                let lease = AgentLease::new(lease_id);
                let lifetime = lease.lifetime();
                let renewal = spawn_client_renewal(Arc::downgrade(inner), Arc::clone(&lifetime));
                let mut state = inner.state.lock().unwrap();
                if state.lease.is_some() {
                    return Err("duplicate lease".into());
                }
                state.lease = Some(ClientLease {
                    id: lease_id,
                    lifetime,
                    ending: false,
                    renewal,
                });
                drop(state);
                AcquireOutcome::Acquired(lease)
            } else {
                AcquireOutcome::Busy
            };
            let _ = sender.send(Ok(outcome));
        }
        ServerMessage::RenewResult { id } => {
            let answer = take_answer(inner, id)?;
            if matches!(answer, Answer::Late) {
                return Ok(());
            }
            let Answer::Pending(PendingRequest::Renew(sender)) = answer else {
                return Err("answer type does not match its request".into());
            };
            let _ = sender.send(Ok(()));
        }
        ServerMessage::ReleaseResult { id } => {
            let answer = take_answer(inner, id)?;
            let _ = take_lease(inner);
            if matches!(answer, Answer::Late) {
                return Ok(());
            }
            let Answer::Pending(PendingRequest::Release(sender)) = answer else {
                return Err("answer type does not match its request".into());
            };
            let _ = sender.send(Ok(()));
        }
        ServerMessage::Error { id, error } => {
            let pending = inner.state.lock().unwrap().pending.remove(&id);
            if let Some(pending) = pending {
                match pending {
                    PendingRequest::Acquire(sender) => {
                        let _ = sender.send(Err(AgentError::Server(error)));
                    }
                    PendingRequest::Renew(sender) | PendingRequest::Release(sender) => {
                        let _ = sender.send(Err(AgentError::Server(error)));
                    }
                    PendingRequest::Fetch(sender) => {
                        let _ = sender.send(Err(AgentError::Server(error)));
                    }
                }
            } else {
                let late = inner.state.lock().unwrap().late.remove(&id);
                if late {
                    return Ok(());
                }
                if let Some(command) = remove_act(inner, id) {
                    inner.hub.emit(AgentPortEvent::Result {
                        command,
                        result: ActionResult::Rejected(error),
                    });
                } else if !act_answer_is_valid(inner, id) {
                    return Err("answer without a request".into());
                }
            }
        }
        ServerMessage::Result {
            id,
            command,
            result,
        } => {
            if remove_act(inner, id).is_none() && !act_answer_is_valid(inner, id) {
                return Err("answer without a request".into());
            }
            inner.hub.emit(AgentPortEvent::Result { command, result });
        }
        ServerMessage::Changed {
            frame,
            width,
            height,
            scene,
            last_change_age_ms,
            last_click_reaction_age_ms,
            last_click_effect_age_ms,
            last_change_small,
            last_change_share,
            changed_since_fetch,
        } => {
            let now = std::time::Instant::now();
            let instant = |age| {
                now.checked_sub(std::time::Duration::from_millis(age))
                    .unwrap_or(now)
            };
            inner.hub.emit(AgentPortEvent::Changed(
                crate::compositor::observer::ObserverUpdate {
                    frame,
                    width,
                    height,
                    scene,
                    last_change_at: last_change_age_ms.map(instant),
                    // Older workers only report the ordinary change timestamp.
                    last_click_reaction_at: last_click_reaction_age_ms
                        .or(last_change_age_ms)
                        .map(instant),
                    last_click_effect_at: last_click_effect_age_ms
                        .or(last_change_age_ms.filter(|_| !last_change_small))
                        .map(instant),
                    last_change_small,
                    last_change_share,
                    changed_since_fetch,
                },
            ));
        }
        ServerMessage::Preempted {
            lease,
            command,
            escape,
        } => {
            lease_ended(inner, lease);
            inner.hub.emit(AgentPortEvent::Preempted {
                lease,
                command,
                escape,
            });
        }
        ServerMessage::StopRequested => inner.hub.emit(AgentPortEvent::StopRequested),
        ServerMessage::LeaseEnded { lease, reason } => {
            lease_ended(inner, lease);
            inner.hub.emit(AgentPortEvent::LeaseEnded { lease, reason });
        }
        ServerMessage::Cursor { x, y } => inner.hub.emit(AgentPortEvent::Cursor { x, y }),
        ServerMessage::Closed => connection_lost(inner),
    }
    Ok(())
}

fn handle_picture(inner: &Arc<ClientInner>, bytes: &[u8]) -> Result<(), String> {
    let (header, jpeg) = protocol::decode_picture(bytes)?;
    let PictureHeader {
        id,
        frame,
        width,
        height,
        scale,
        image_width,
        image_height,
        scene,
        ..
    } = header;
    let answer = take_answer(inner, id)?;
    if matches!(answer, Answer::Late) {
        return Ok(());
    }
    let Answer::Pending(PendingRequest::Fetch(sender)) = answer else {
        return Err("picture does not match its request".into());
    };
    let _ = sender.send(Ok(Picture {
        jpeg,
        frame,
        width,
        height,
        scale,
        image_width,
        image_height,
        scene,
    }));
    Ok(())
}

fn spawn_client_renewal(inner: Weak<ClientInner>, lifetime: Arc<LeaseLifetime>) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(RENEW_INTERVAL);
        interval.tick().await;
        loop {
            let lifetime_notice = lifetime.notified();
            tokio::select! {
                _ = interval.tick() => {
                    if !lifetime.active() {
                        break;
                    }
                    let Some(inner) = inner.upgrade() else {
                        break;
                    };
                    if !inner.open.load(Ordering::Acquire) {
                        break;
                    }
                    if !generation_valid(&inner) {
                        connection_lost(&inner);
                        break;
                    }
                    tokio::spawn(async move {
                        let _ = send_renew(&inner).await;
                    });
                }
                _ = lifetime_notice => {
                    if lifetime.drop_requested() {
                        if let Some(inner) = inner.upgrade() {
                            mark_lease_ending(&inner);
                            let _ = send_release(&inner).await;
                        }
                    }
                    break;
                }
            }
        }
    })
}

fn register_simple(
    inner: &Arc<ClientInner>,
    make: impl FnOnce(oneshot::Sender<Result<(), AgentError>>) -> PendingRequest,
) -> Result<(u64, oneshot::Receiver<Result<(), AgentError>>), AgentError> {
    let (sender, receiver) = oneshot::channel();
    let mut state = inner.state.lock().unwrap();
    if !inner.open.load(Ordering::Acquire) {
        return Err(AgentError::ConnectionLost);
    }
    state.next_id += 1;
    let id = state.next_id;
    state.pending.insert(id, make(sender));
    drop(state);
    Ok((id, receiver))
}

fn send_simple(
    inner: &Arc<ClientInner>,
    message: ClientMessage,
    id: u64,
) -> Result<(), AgentError> {
    if !inner.open.load(Ordering::Acquire) {
        return Err(AgentError::ConnectionLost);
    }
    let text = protocol::text(&message).map_err(AgentError::Protocol)?;
    if inner.outbound.send(ClientOutbound::Text(text)).is_err() {
        inner.state.lock().unwrap().pending.remove(&id);
        return Err(AgentError::ConnectionLost);
    }
    Ok(())
}

async fn send_renew(inner: &Arc<ClientInner>) -> Result<(), AgentError> {
    let (id, receiver) = register_simple(inner, PendingRequest::Renew)?;
    send_simple(inner, ClientMessage::Renew { id }, id)?;
    wait_response(inner, id, receiver).await
}

async fn send_release(inner: &Arc<ClientInner>) -> Result<(), AgentError> {
    let (id, receiver) = register_simple(inner, PendingRequest::Release)?;
    send_simple(inner, ClientMessage::Release { id }, id)?;
    wait_response(inner, id, receiver).await
}

pub async fn connect(id: &str) -> Result<(WorkerPort, AgentEvents), AgentError> {
    let endpoint = crate::remote::worker::endpoint(id).map_err(AgentError::Connect)?;
    connect_inner(endpoint, Some(id.to_owned()), REQUEST_TIMEOUT).await
}

pub async fn connect_endpoint(
    endpoint: &Endpoint,
) -> Result<(WorkerPort, AgentEvents), AgentError> {
    connect_inner(endpoint.clone(), None, REQUEST_TIMEOUT).await
}

async fn connect_inner(
    endpoint: Endpoint,
    id: Option<String>,
    request_timeout: std::time::Duration,
) -> Result<(WorkerPort, AgentEvents), AgentError> {
    let url = format!("ws://127.0.0.1:{}/internal/agent", endpoint.port);
    let mut request = url
        .into_client_request()
        .map_err(|e| AgentError::Connect(e.to_string()))?;
    let credentials =
        base64::engine::general_purpose::STANDARD.encode(format!("worker:{}", endpoint.password));
    request.headers_mut().insert(
        header::AUTHORIZATION,
        format!("Basic {credentials}")
            .parse()
            .map_err(|_| AgentError::Protocol("invalid basic credentials".into()))?,
    );
    let config = tokio_tungstenite::tungstenite::protocol::WebSocketConfig {
        max_message_size: Some(CLIENT_MESSAGE_LIMIT),
        max_frame_size: Some(CLIENT_MESSAGE_LIMIT),
        write_buffer_size: 0,
        ..Default::default()
    };
    let (socket, _) = tokio::time::timeout(
        CONNECT_TIMEOUT,
        tokio_tungstenite::connect_async_with_config(request, Some(config), true),
    )
    .await
    .map_err(|_| AgentError::Timeout)?
    .map_err(|e| AgentError::Connect(e.to_string()))?;

    let (outbound, receiver) = mpsc::unbounded_channel();
    let hub = Arc::new(EventHub::default());
    let inner = Arc::new(ClientInner {
        outbound,
        hub: Arc::clone(&hub),
        state: Mutex::new(ClientState::default()),
        open: AtomicBool::new(true),
        close: Notify::new(),
        request_timeout,
        endpoint: id.map(|id| EndpointCheck {
            id,
            generation: endpoint.generation.clone(),
        }),
    });
    let (sink, stream) = socket.split();
    tokio::spawn(client_writer(sink, receiver, Arc::clone(&inner)));
    tokio::spawn(client_reader(stream, Arc::clone(&inner)));
    let port = WorkerPort {
        inner: Arc::clone(&inner),
    };
    if inner.endpoint.is_some() && !generation_valid(&inner) {
        drop(port);
        return Err(AgentError::ConnectionLost);
    }
    Ok((port, AgentEvents { hub }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compositor::sharp::SharpPicture;
    use crate::{
        compositor::{
            agent_seat::{AgentEvent, AgentRequest},
            observer::SceneState,
        },
        config::{ui::UiConfig, Config},
        runtime_settings::RuntimeSettings,
    };
    use axum::{extract::ws::WebSocketUpgrade, response::Response, routing::get, Router};
    use serde_json::Value;
    use std::{
        os::fd::AsRawFd,
        sync::atomic::AtomicBool,
        time::{Duration, Instant},
    };
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::{TcpListener, TcpStream},
        sync::Notify,
    };

    /// Holds the socket writer back, as a reader that stops reading would.
    #[derive(Default)]
    pub(super) struct WriterGate {
        blocked: AtomicBool,
        notify: Notify,
    }

    impl WriterGate {
        fn block(&self) {
            self.blocked.store(true, Ordering::Release);
        }

        fn unblock(&self) {
            self.blocked.store(false, Ordering::Release);
            self.notify.notify_one();
        }

        pub(super) async fn wait(&self) {
            while self.blocked.load(Ordering::Acquire) {
                self.notify.notified().await;
            }
        }
    }

    #[derive(Default)]
    struct FakeInner {
        lease: Option<(u64, mpsc::UnboundedSender<AgentEvent>)>,
        escape: Option<mpsc::UnboundedSender<AgentEvent>>,
        renewals: usize,
        releases: usize,
        acts: usize,
        last_action: Option<AgentAction>,
        next_lease: u64,
    }

    struct FakeSeat {
        inner: Mutex<FakeInner>,
        hold_acquire: AtomicBool,
        hold_acts: AtomicBool,
        acquire_seen: Notify,
        acquire_gate: Notify,
        renew_seen: Notify,
        release_seen: Notify,
        act_seen: Notify,
    }

    impl FakeSeat {
        fn new() -> Self {
            Self {
                inner: Mutex::new(FakeInner::default()),
                hold_acquire: AtomicBool::new(false),
                hold_acts: AtomicBool::new(false),
                acquire_seen: Notify::new(),
                acquire_gate: Notify::new(),
                renew_seen: Notify::new(),
                release_seen: Notify::new(),
                act_seen: Notify::new(),
            }
        }

        fn counts(&self) -> (usize, usize, usize) {
            let inner = self.inner.lock().unwrap();
            (inner.renewals, inner.releases, inner.acts)
        }

        fn release_acquire(&self) {
            self.acquire_gate.notify_one();
        }

        fn preempt(&self, command: Option<u64>, escape: bool) {
            let mut inner = self.inner.lock().unwrap();
            if let Some((_, events)) = inner.lease.take() {
                let _ = events.send(AgentEvent::Preempted { command, escape });
                inner.escape = Some(events);
            }
        }

        fn stop_requested(&self) {
            let mut inner = self.inner.lock().unwrap();
            if let Some(events) = inner.escape.take() {
                let _ = events.send(AgentEvent::StopRequested);
            }
        }
    }

    async fn run_fake_seat(
        mut requests: mpsc::UnboundedReceiver<AgentRequest>,
        fake: Arc<FakeSeat>,
    ) {
        while let Some(request) = requests.recv().await {
            match request {
                // Frame 0 stands for a window that stays as it is.
                AgentRequest::Sharp { request, .. } => {
                    if request.frame != 0 {
                        let _ = request.reply.send(Arc::new(SharpPicture {
                            pixels: vec![40; 192 * 120 * 4],
                            width: 96,
                            height: 60,
                        }));
                    }
                }
                AgentRequest::Acquire { events } => {
                    fake.acquire_seen.notify_one();
                    if fake.hold_acquire.load(Ordering::Relaxed) {
                        fake.acquire_gate.notified().await;
                    }
                    let mut inner = fake.inner.lock().unwrap();
                    if inner.lease.is_some() {
                        let _ = events.send(AgentEvent::Busy);
                    } else {
                        inner.next_lease += 1;
                        let lease = inner.next_lease;
                        if events.send(AgentEvent::Acquired { lease }).is_ok() {
                            inner.lease = Some((lease, events));
                        }
                    }
                }
                AgentRequest::Renew { lease } => {
                    let mut inner = fake.inner.lock().unwrap();
                    if inner
                        .lease
                        .as_ref()
                        .is_some_and(|(current, _)| *current == lease)
                    {
                        inner.renewals += 1;
                        fake.renew_seen.notify_one();
                        if let Some((_, events)) = inner.lease.as_ref() {
                            let _ = events.send(AgentEvent::Renewed { lease });
                        }
                    }
                }
                AgentRequest::Release { lease } => {
                    let mut inner = fake.inner.lock().unwrap();
                    if inner
                        .lease
                        .as_ref()
                        .is_some_and(|(current, _)| *current == lease)
                    {
                        inner.releases += 1;
                        fake.release_seen.notify_one();
                        if let Some((_, events)) = inner.lease.take() {
                            let _ = events.send(AgentEvent::LeaseEnded {
                                reason: crate::compositor::agent_seat::LeaseEndReason::Released,
                            });
                        }
                    }
                }
                AgentRequest::Act {
                    lease,
                    command,
                    action,
                    ..
                } => {
                    let mut inner = fake.inner.lock().unwrap();
                    if inner
                        .lease
                        .as_ref()
                        .is_some_and(|(current, _)| *current == lease)
                    {
                        inner.acts += 1;
                        inner.last_action = Some(action);
                        fake.act_seen.notify_one();
                        if !fake.hold_acts.load(Ordering::Relaxed) {
                            if let Some((_, events)) = inner.lease.as_ref() {
                                let _ = events.send(AgentEvent::Result {
                                    command,
                                    result: ActionResult::Ok,
                                });
                            }
                        }
                    }
                }
            }
        }
    }

    struct Fixture {
        shared: Arc<SharedState>,
        fake: Arc<FakeSeat>,
        gate: Arc<WriterGate>,
        port: u16,
        shutdown: Arc<Notify>,
        server: JoinHandle<()>,
    }

    async fn test_upgrade(
        State((state, shutdown, gate)): State<(Arc<SharedState>, Arc<Notify>, Arc<WriterGate>)>,
        ws: WebSocketUpgrade,
    ) -> Response {
        ws.max_message_size(WORKER_MESSAGE_LIMIT)
            .max_frame_size(WORKER_MESSAGE_LIMIT)
            .write_buffer_size(0)
            .on_upgrade(move |socket| async move {
                let mut outbound = OutboundQueue::new();
                outbound.writer_gate = Some(gate);
                tokio::select! {
                    _ = serve_queue(socket, state, outbound) => {}
                    _ = shutdown.notified() => {}
                }
            })
    }

    async fn fixture() -> Fixture {
        let config = Config::default();
        let shared = Arc::new(SharedState::new(
            config.clone(),
            UiConfig::from_env(&config),
            mpsc::unbounded_channel().0,
            Arc::new(RuntimeSettings::new(&config)),
            None,
            None,
        ));
        let fake = Arc::new(FakeSeat::new());
        let agent_rx = shared.take_agent_receiver().unwrap();
        tokio::spawn(run_fake_seat(agent_rx, Arc::clone(&fake)));
        let shutdown = Arc::new(Notify::new());
        let gate = Arc::new(WriterGate::default());
        let router = Router::new()
            .route("/internal/agent", get(test_upgrade))
            .with_state((
                Arc::clone(&shared),
                Arc::clone(&shutdown),
                Arc::clone(&gate),
            ));
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        Fixture {
            shared,
            fake,
            gate,
            port,
            shutdown,
            server,
        }
    }

    impl Fixture {
        fn endpoint(&self) -> Endpoint {
            Endpoint {
                port: self.port,
                password: "test-password".into(),
                generation: "test-generation".into(),
                supervisor: std::process::id(),
            }
        }

        async fn connect(&self) -> (WorkerPort, AgentEvents) {
            connect_inner(self.endpoint(), None, Duration::from_secs(5))
                .await
                .unwrap()
        }

        fn stop(self) {
            self.shutdown.notify_waiters();
            self.server.abort();
        }
    }

    struct RawFrame {
        opcode: u8,
        payload: Vec<u8>,
    }

    struct RawWs {
        stream: TcpStream,
    }

    impl RawWs {
        async fn connect(port: u16) -> Self {
            let stream = TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, port))
                .await
                .unwrap();
            let size: libc::c_int = 4096;
            unsafe {
                libc::setsockopt(
                    stream.as_raw_fd(),
                    libc::SOL_SOCKET,
                    libc::SO_RCVBUF,
                    &size as *const _ as *const libc::c_void,
                    std::mem::size_of_val(&size) as libc::socklen_t,
                );
            }
            let request = format!(
                "GET /internal/agent HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\nAuthorization: Basic d29ya2VyOnRlc3QtcGFzc3dvcmQ=\r\n\r\n"
            );
            let mut ws = Self { stream };
            ws.stream.write_all(request.as_bytes()).await.unwrap();
            let mut response = Vec::new();
            let mut byte = [0u8; 1];
            while !response.ends_with(b"\r\n\r\n") {
                ws.stream.read_exact(&mut byte).await.unwrap();
                response.push(byte[0]);
                assert!(response.len() < 4096);
            }
            assert!(String::from_utf8_lossy(&response).starts_with("HTTP/1.1 101"));
            ws
        }

        async fn write_frame(&mut self, opcode: u8, payload: &[u8]) {
            let mut frame = vec![0x80 | opcode];
            let mask = [1u8, 2, 3, 4];
            if payload.len() < 126 {
                frame.push(0x80 | payload.len() as u8);
            } else if payload.len() <= u16::MAX as usize {
                frame.push(0x80 | 126);
                frame.extend_from_slice(&(payload.len() as u16).to_be_bytes());
            } else {
                frame.push(0x80 | 127);
                frame.extend_from_slice(&(payload.len() as u64).to_be_bytes());
            }
            frame.extend_from_slice(&mask);
            frame.extend(
                payload
                    .iter()
                    .enumerate()
                    .map(|(index, byte)| byte ^ mask[index % 4]),
            );
            self.stream.write_all(&frame).await.unwrap();
        }

        async fn send_text(&mut self, text: &str) {
            self.write_frame(1, text.as_bytes()).await;
        }

        async fn read_header(&mut self) -> (u8, u64) {
            let mut first = [0u8; 2];
            self.stream.read_exact(&mut first).await.unwrap();
            let opcode = first[0] & 0x0f;
            let masked = first[1] & 0x80 != 0;
            assert!(!masked);
            let mut length = u64::from(first[1] & 0x7f);
            if length == 126 {
                let mut bytes = [0u8; 2];
                self.stream.read_exact(&mut bytes).await.unwrap();
                length = u64::from(u16::from_be_bytes(bytes));
            } else if length == 127 {
                let mut bytes = [0u8; 8];
                self.stream.read_exact(&mut bytes).await.unwrap();
                length = u64::from_be_bytes(bytes);
            }
            (opcode, length)
        }

        async fn read_payload(&mut self, length: u64) -> Vec<u8> {
            let mut payload = vec![0u8; length as usize];
            self.stream.read_exact(&mut payload).await.unwrap();
            payload
        }

        async fn read_frame(&mut self) -> RawFrame {
            let (opcode, length) = self.read_header().await;
            let payload = self.read_payload(length).await;
            RawFrame { opcode, payload }
        }
    }

    fn json(frame: &RawFrame) -> Value {
        assert_eq!(frame.opcode, 1);
        serde_json::from_slice(&frame.payload).unwrap()
    }

    async fn raw_acquire(ws: &mut RawWs, id: u64) -> u64 {
        ws.send_text(&format!(r#"{{"type":"acquire","id":{id}}}"#))
            .await;
        let answer = json(&ws.read_frame().await);
        assert_eq!(answer["type"], "acquire_result");
        answer["lease"].as_u64().unwrap()
    }

    fn pixels(width: usize, height: usize, seed: u8) -> Vec<u8> {
        let mut pixels = vec![0u8; width * height * 4];
        for (index, pixel) in pixels.chunks_exact_mut(4).enumerate() {
            pixel[0] = seed.wrapping_add(index as u8);
            pixel[1] = seed.wrapping_add((index / 3) as u8);
            pixel[2] = seed.wrapping_add((index / 7) as u8);
            pixel[3] = 255;
        }
        pixels
    }

    async fn push_frame(shared: &SharedState, width: usize, height: usize, seed: u8) -> u64 {
        let mut updates = shared.observer.subscribe();
        let previous = updates.borrow().frame;
        shared.observer.push(
            pixels(width, height, seed),
            width as u32,
            height as u32,
            1.0,
            SceneState {
                cursor_shape: Some("zoom-out".into()),
                ..SceneState::default()
            },
            Instant::now(),
        );
        tokio::time::timeout(Duration::from_millis(500), async move {
            loop {
                let frame = updates.borrow().frame;
                if frame != previous && frame != 0 {
                    return frame;
                }
                updates.changed().await.unwrap();
            }
        })
        .await
        .unwrap()
    }

    async fn next_event(events: &mut AgentEvents) -> AgentPortEvent {
        tokio::time::timeout(Duration::from_millis(500), events.recv())
            .await
            .unwrap()
            .unwrap()
    }

    #[tokio::test]
    async fn worker_does_not_renew_a_silent_connection() {
        let fixture = fixture().await;
        let mut ws = RawWs::connect(fixture.port).await;
        raw_acquire(&mut ws, 1).await;
        let silent = tokio::time::timeout(
            Duration::from_millis(100),
            fixture.fake.renew_seen.notified(),
        )
        .await;
        assert!(silent.is_err(), "the worker renewed on the client's behalf");
        drop(ws);
        fixture.stop();
    }

    #[tokio::test]
    async fn control_requests_keep_wire_order_while_acquire_is_blocked() {
        let fixture = fixture().await;
        fixture.fake.hold_acquire.store(true, Ordering::Relaxed);
        let mut ws = RawWs::connect(fixture.port).await;
        ws.send_text(r#"{"type":"acquire","id":1}"#).await;
        tokio::time::timeout(
            Duration::from_millis(200),
            fixture.fake.acquire_seen.notified(),
        )
        .await
        .unwrap();
        ws.send_text(r#"{"type":"release","id":2}"#).await;
        for _ in 0..100 {
            tokio::task::yield_now().await;
        }
        fixture.fake.release_acquire();

        let first = json(&ws.read_frame().await);
        let second = json(&ws.read_frame().await);
        assert_eq!(
            (first["type"].as_str(), first["id"].as_u64()),
            (Some("acquire_result"), Some(1))
        );
        assert_eq!(
            (second["type"].as_str(), second["id"].as_u64()),
            (Some("release_result"), Some(2))
        );
        assert_eq!(fixture.fake.counts().1, 1);
        fixture.stop();
    }

    #[tokio::test]
    async fn late_acquire_is_ignored_and_released_without_closing() {
        let fixture = fixture().await;
        fixture.fake.hold_acquire.store(true, Ordering::Relaxed);
        let (port, _events) = connect_inner(fixture.endpoint(), None, Duration::from_millis(150))
            .await
            .unwrap();
        let port = Arc::new(port);
        let acquiring = {
            let port = Arc::clone(&port);
            tokio::spawn(async move { port.acquire().await })
        };
        tokio::time::timeout(
            Duration::from_millis(200),
            fixture.fake.acquire_seen.notified(),
        )
        .await
        .unwrap();
        assert!(matches!(acquiring.await.unwrap(), Err(AgentError::Timeout)));
        fixture.fake.release_acquire();
        tokio::time::timeout(
            Duration::from_millis(500),
            fixture.fake.release_seen.notified(),
        )
        .await
        .unwrap();

        fixture.fake.hold_acquire.store(false, Ordering::Relaxed);
        let second = port.acquire().await.unwrap();
        assert!(matches!(second, AcquireOutcome::Acquired(_)));
        fixture.stop();
    }

    #[tokio::test]
    async fn cancelled_acquire_does_not_block_a_later_acquire() {
        let (sender, receiver) = mpsc::unbounded_channel();
        let fake = Arc::new(FakeSeat::new());
        fake.hold_acquire.store(true, Ordering::Relaxed);
        tokio::spawn(run_fake_seat(receiver, Arc::clone(&fake)));
        let (port, _events) = LocalPort::new_passive(
            sender,
            Arc::new(crate::compositor::observer::Observer::new()),
        );
        let port = Arc::new(port);
        let first = tokio::spawn({
            let port = Arc::clone(&port);
            async move { port.acquire().await }
        });
        tokio::time::timeout(Duration::from_millis(200), fake.acquire_seen.notified())
            .await
            .unwrap();
        first.abort();
        let _ = first.await;
        fake.release_acquire();
        fake.hold_acquire.store(false, Ordering::Relaxed);
        assert!(matches!(
            port.acquire().await.unwrap(),
            AcquireOutcome::Acquired(_)
        ));
    }

    #[tokio::test]
    async fn lease_end_preemption_and_port_close_are_distinct_events() {
        let fixture = fixture().await;
        let (port, mut events) = fixture.connect().await;
        let lease = match port.acquire().await.unwrap() {
            AcquireOutcome::Acquired(lease) => lease,
            AcquireOutcome::Busy => panic!("fresh port is busy"),
        };
        assert!(lease.id() > 0);

        fixture.fake.preempt(None, true);
        assert!(matches!(
            next_event(&mut events).await,
            AgentPortEvent::Preempted { .. }
        ));
        fixture.fake.stop_requested();
        assert!(matches!(
            next_event(&mut events).await,
            AgentPortEvent::StopRequested
        ));
        drop(lease);
        drop(port);
        assert!(matches!(
            next_event(&mut events).await,
            AgentPortEvent::Closed
        ));
        assert!(events.recv().await.is_none());
        fixture.stop();
    }

    #[tokio::test]
    async fn graceful_release_reports_lease_ended_before_port_closed() {
        let fixture = fixture().await;
        let (port, mut events) = fixture.connect().await;
        let _lease = match port.acquire().await.unwrap() {
            AcquireOutcome::Acquired(lease) => lease,
            AcquireOutcome::Busy => panic!("fresh port is busy"),
        };
        port.release().await.unwrap();
        assert!(matches!(
            next_event(&mut events).await,
            AgentPortEvent::LeaseEnded {
                reason: crate::compositor::agent_seat::LeaseEndReason::Released,
                ..
            }
        ));
        drop(port);
        assert!(matches!(
            next_event(&mut events).await,
            AgentPortEvent::Closed
        ));
        assert!(events.recv().await.is_none());
        fixture.stop();
    }

    #[tokio::test]
    async fn exact_pixels_of_a_region_arrive_without_loss() {
        let fixture = fixture().await;
        let (port, _events) = fixture.connect().await;
        let _lease = match port.acquire().await.unwrap() {
            AcquireOutcome::Acquired(lease) => lease,
            AcquireOutcome::Busy => panic!("fresh port is busy"),
        };
        push_frame(&fixture.shared, 96, 60, 3).await;
        let region = NormalizedRect {
            x1: 250,
            y1: 500,
            x2: 750,
            y2: 1000,
        };
        let get = |sharp| port.fetch_exact(96, Exact { region, sharp });
        let native = get(None).await.unwrap();
        assert_eq!((native.width, native.height), (96, 60));
        let image = image::load_from_memory(&native.jpeg).unwrap().into_rgb8();
        assert_eq!(image.dimensions(), (48, 30));
        let desktop = pixels(96, 60, 3);
        for (x, y, p) in image.enumerate_pixels() {
            let at = ((y as usize + 30) * 96 + x as usize + 24) * 4;
            assert_eq!(p.0, [desktop[at + 2], desktop[at + 1], desktop[at]]);
        }

        let sharp = get(Some(1)).await.unwrap();
        assert_eq!((sharp.image_width, sharp.image_height), (96, 60));
        assert_eq!((sharp.width, sharp.height), (96, 60));
        let image = image::load_from_memory(&sharp.jpeg).unwrap().into_rgb8();
        assert!(image.pixels().all(|p| p.0 == [40; 3]));

        // A window that cannot do it costs neither the connection nor the time-out.
        assert!(matches!(get(Some(0)).await, Err(AgentError::Server(_))));
        assert!(get(None).await.is_ok());
        fixture.stop();
    }

    #[tokio::test]
    async fn acquire_fetch_act_and_release_work_over_loopback() {
        let fixture = fixture().await;
        let (port, mut events) = fixture.connect().await;
        let _lease = match port.acquire().await.unwrap() {
            AcquireOutcome::Acquired(lease) => lease,
            AcquireOutcome::Busy => panic!("fresh port is busy"),
        };
        let frame = push_frame(&fixture.shared, 96, 60, 3).await;
        let AgentPortEvent::Changed(update) = next_event(&mut events).await else {
            panic!("missing observer update");
        };
        assert_eq!(update.scene.cursor_shape.as_deref(), Some("zoom-out"));
        assert!(update.last_click_reaction_at.is_some());
        assert!(update.last_click_effect_at.is_some());
        let picture = port.fetch(96, None).await.unwrap();
        assert_eq!(picture.scene, update.scene);
        assert_eq!(picture.frame, frame);
        assert_eq!((picture.width, picture.height), (96, 60));
        assert_eq!((picture.image_width, picture.image_height), (96, 60));
        let decoded = image::load_from_memory(&picture.jpeg).unwrap();
        assert_eq!(decoded.width(), 96);
        assert_eq!(decoded.height(), 60);

        let click = AgentAction::Click {
            x: 10,
            y: 11,
            button: 0,
            count: 1,
            modifiers: vec![],
            allow_line_change: true,
            confirmed_window: Some((&picture.scene).into()),
        };
        port.act(9, frame, picture.scene.focused_window_key, click.clone())
            .await
            .unwrap();
        let mut saw_cursor = false;
        let mut saw_result = false;
        for _ in 0..5 {
            match next_event(&mut events).await {
                AgentPortEvent::Cursor { x: 10, y: 11 } => saw_cursor = true,
                AgentPortEvent::Result {
                    command: 9,
                    result: ActionResult::Ok,
                } => saw_result = true,
                AgentPortEvent::Changed(_) => {}
                other => panic!("unexpected event: {other:?}"),
            }
            if saw_cursor && saw_result {
                break;
            }
        }
        assert!(saw_cursor && saw_result);
        assert_eq!(fixture.fake.inner.lock().unwrap().last_action, Some(click));
        port.release().await.unwrap();
        fixture.stop();
    }

    #[tokio::test]
    async fn dropped_client_releases_the_lease() {
        let fixture = fixture().await;
        let (port, _events) = fixture.connect().await;
        let lease = match port.acquire().await.unwrap() {
            AcquireOutcome::Acquired(lease) => lease,
            AcquireOutcome::Busy => panic!("fresh port is busy"),
        };
        drop(port);
        tokio::time::timeout(
            Duration::from_millis(500),
            fixture.fake.release_seen.notified(),
        )
        .await
        .unwrap();
        drop(lease);
        fixture.stop();
    }

    #[tokio::test]
    async fn a_picture_waits_for_earlier_ones_even_if_nobody_wants_them_any_more() {
        let fixture = fixture().await;
        let (port, _events) = fixture.connect().await;
        let port = Arc::new(port);
        let _lease = port.acquire().await.unwrap();
        // Both places stay taken until the desktop has a frame.
        for _ in 0..2 {
            let fetch = tokio::time::timeout(Duration::from_millis(20), port.fetch(96, None));
            assert!(fetch.await.is_err());
        }
        let pair = [None, Some(protocol::WHOLE)].map(|region| {
            let port = Arc::clone(&port);
            tokio::spawn(async move { port.fetch(96, region).await })
        });
        tokio::time::sleep(Duration::from_millis(50)).await;
        push_frame(&fixture.shared, 96, 60, 3).await;
        for picture in pair {
            assert_eq!(picture.await.unwrap().unwrap().width, 96);
        }
        fixture.stop();
    }

    #[tokio::test]
    async fn lost_worker_fails_fetch_marks_act_unknown_and_never_resends() {
        let fixture = fixture().await;
        fixture.fake.hold_acts.store(true, Ordering::Relaxed);
        let (port, mut events) = fixture.connect().await;
        let port = Arc::new(port);
        let _lease = match port.acquire().await.unwrap() {
            AcquireOutcome::Acquired(lease) => lease,
            AcquireOutcome::Busy => panic!("fresh port is busy"),
        };
        let fetch = {
            let port = Arc::clone(&port);
            tokio::spawn(async move { port.fetch(96, None).await })
        };
        port.act(42, 0, None, AgentAction::Move { x: 1, y: 1 })
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_millis(200), fixture.fake.act_seen.notified())
            .await
            .unwrap();
        fixture.shutdown.notify_waiters();

        assert!(matches!(
            fetch.await.unwrap(),
            Err(AgentError::ConnectionLost)
        ));
        let mut unknown = false;
        for _ in 0..5 {
            if let AgentPortEvent::Result {
                command: 42,
                result: ActionResult::Unknown,
            } = next_event(&mut events).await
            {
                unknown = true;
                break;
            }
        }
        assert!(unknown);
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
        assert_eq!(fixture.fake.counts().2, 1, "act was resent");
        fixture.stop();
    }

    async fn malformed_input_releases_lease(payload: Vec<u8>) {
        let fixture = fixture().await;
        let mut ws = RawWs::connect(fixture.port).await;
        raw_acquire(&mut ws, 1).await;
        ws.write_frame(1, &payload).await;
        let mut buf = [0u8; 256];
        for _ in 0..4 {
            let read = tokio::time::timeout(Duration::from_millis(200), ws.stream.read(&mut buf))
                .await
                .unwrap()
                .unwrap_or(0);
            if read == 0 {
                break;
            }
        }
        tokio::time::timeout(
            Duration::from_millis(500),
            fixture.fake.release_seen.notified(),
        )
        .await
        .unwrap();
        fixture.stop();
    }

    #[tokio::test]
    async fn malformed_unknown_and_oversized_messages_close_and_release() {
        malformed_input_releases_lease(b"{".to_vec()).await;
        malformed_input_releases_lease(br#"{"type":"does_not_exist","id":2}"#.to_vec()).await;
        let mut oversized = br#"{"type":"renew","id":3,"padding":""#.to_vec();
        oversized.extend_from_slice(&vec![b'x'; WORKER_MESSAGE_LIMIT + 1]);
        oversized.push(b'}');
        malformed_input_releases_lease(oversized).await;
    }

    #[tokio::test]
    async fn renew_and_results_are_answered_while_fetches_are_blocked() {
        let fixture = fixture().await;
        let mut ws = RawWs::connect(fixture.port).await;
        let lease = raw_acquire(&mut ws, 1).await;
        for id in 10..=12 {
            ws.send_text(&format!(
                r#"{{"type":"fetch","id":{id},"max_side":96,"region":null}}"#
            ))
            .await;
        }
        let busy = json(&ws.read_frame().await);
        assert_eq!(busy["type"], "error");
        assert_eq!(busy["error"], "fetch_busy");

        ws.send_text(r#"{"type":"renew","id":2}"#).await;
        ws.send_text(&format!(
            r#"{{"type":"act","id":20,"lease":{lease},"command":5,"frame":0,"focus":null,"action":{{"Move":{{"x":1,"y":2}}}}}}"#
        ))
        .await;
        let mut renewed = false;
        let mut result = false;
        for _ in 0..5 {
            let message = json(&ws.read_frame().await);
            match message["type"].as_str() {
                Some("renew_result") if message["id"] == 2 => renewed = true,
                Some("result") if message["command"] == 5 => result = true,
                _ => {}
            }
            if renewed && result {
                break;
            }
        }
        assert!(renewed && result);

        push_frame(&fixture.shared, 96, 60, 9).await;
        let mut pictures = 0;
        for _ in 0..3 {
            let frame = ws.read_frame().await;
            if frame.opcode == 2 {
                let (header, jpeg) = protocol::decode_picture(&frame.payload).unwrap();
                assert_eq!(header.image_width, 96);
                assert!(image::load_from_memory(&jpeg).is_ok());
                pictures += 1;
            }
            if pictures == 2 {
                break;
            }
        }
        assert_eq!(pictures, 2);
        fixture.stop();
    }

    fn noisy_pixels(width: usize, height: usize) -> Vec<u8> {
        let mut pixels = vec![0u8; width * height * 4];
        let mut state = 0x9e3779b9u32;
        for pixel in pixels.chunks_exact_mut(4) {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            pixel[0] = state as u8;
            pixel[1] = (state >> 8) as u8;
            pixel[2] = (state >> 16) as u8;
            pixel[3] = 255;
        }
        pixels
    }

    async fn push_exact_frame(
        shared: &SharedState,
        width: usize,
        height: usize,
        bytes: Vec<u8>,
    ) -> u64 {
        let mut updates = shared.observer.subscribe();
        let previous = updates.borrow().frame;
        shared.observer.push(
            bytes,
            width as u32,
            height as u32,
            1.0,
            SceneState::default(),
            Instant::now(),
        );
        tokio::time::timeout(Duration::from_millis(700), async move {
            loop {
                let frame = updates.borrow().frame;
                if frame != previous && frame != 0 {
                    return frame;
                }
                updates.changed().await.unwrap();
            }
        })
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn slow_reader_gets_latest_change_every_result_and_fetch_stays_bounded() {
        let fixture = fixture().await;
        let mut ws = RawWs::connect(fixture.port).await;
        let lease = raw_acquire(&mut ws, 1).await;
        fixture.gate.block();
        push_exact_frame(&fixture.shared, 96, 60, noisy_pixels(96, 60)).await;
        ws.send_text(r#"{"type":"fetch","id":10,"max_side":96,"region":null}"#)
            .await;
        for id in 11..=12 {
            ws.send_text(&format!(
                r#"{{"type":"fetch","id":{id},"max_side":96,"region":null}}"#
            ))
            .await;
        }
        for _ in 0..20 {
            tokio::task::yield_now().await;
        }

        let mut latest = 0;
        for seed in 20..23 {
            latest = push_frame(&fixture.shared, 96, 60, seed).await;
        }
        for command in 30..32 {
            ws.send_text(&format!(
                r#"{{"type":"act","id":{command},"lease":{lease},"command":{command},"frame":0,"focus":null,"action":{{"Move":{{"x":1,"y":2}}}}}}"#
            ))
            .await;
        }
        tokio::time::timeout(Duration::from_millis(300), async {
            while fixture.fake.counts().2 < 2 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        tokio::time::sleep(Duration::from_millis(10)).await;
        fixture.gate.unblock();

        let mut results = 0;
        let mut errors = 0;
        let mut changes = 0;
        let mut pictures = 0;
        let mut newest_seen = false;
        tokio::time::timeout(Duration::from_millis(700), async {
            for _ in 0..6 {
                let frame = ws.read_frame().await;
                match frame.opcode {
                    1 => {
                        let message: Value = serde_json::from_slice(&frame.payload).unwrap();
                        match message["type"].as_str() {
                            Some("result") => results += 1,
                            Some("error") => {
                                errors += 1;
                                assert_eq!(message["error"], "fetch_busy");
                            }
                            Some("changed") => {
                                changes += 1;
                                newest_seen |= message["frame"].as_u64() == Some(latest);
                            }
                            _ => {}
                        }
                    }
                    2 => pictures += 1,
                    other => panic!("unexpected websocket opcode {other}"),
                }
            }
        })
        .await
        .unwrap();
        assert_eq!(results, 2, "every result must be delivered");
        assert_eq!(
            errors, 1,
            "third fetch must stay outside the two-permit limit"
        );
        assert_eq!(changes, 1, "queued changes must coalesce");
        assert!(newest_seen, "slow reader did not get the newest change");
        assert_eq!(pictures, 2, "a third picture was written");
        fixture.stop();
    }

    async fn production_handler_status(shared: Arc<SharedState>, upgrade: bool) -> String {
        let router = Router::new()
            .route("/internal/agent", get(handler))
            .with_state(shared);
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        let mut stream = TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, port))
            .await
            .unwrap();
        let upgrade_headers = if upgrade {
            "Upgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n"
        } else {
            ""
        };
        let request = format!(
            "GET /internal/agent HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Basic d29ya2VyOnRlc3QtcGFzc3dvcmQ=\r\n{upgrade_headers}\r\n"
        );
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut buf = [0u8; 512];
        let len = stream.read(&mut buf).await.unwrap();
        server.abort();
        String::from_utf8_lossy(&buf[..len])
            .lines()
            .next()
            .unwrap()
            .to_owned()
    }

    #[tokio::test]
    async fn manager_refuses_worker_endpoint_before_websocket_extraction() {
        let fixture = fixture().await;
        assert!(
            production_handler_status(Arc::clone(&fixture.shared), false)
                .await
                .contains("404")
        );
        assert!(production_handler_status(Arc::clone(&fixture.shared), true)
            .await
            .contains("404"));
        fixture.stop();
    }

    #[test]
    fn worker_endpoint_header_refusal_order() {
        let headers = HeaderMap::new();
        assert_eq!(
            endpoint_access_status(&headers, false).unwrap_err(),
            StatusCode::NOT_FOUND
        );
        assert!(endpoint_access_status(&headers, true).is_ok());

        let mut headers = HeaderMap::new();
        headers.insert(header::ORIGIN, "https://example.test".parse().unwrap());
        assert_eq!(
            endpoint_access_status(&headers, true).unwrap_err(),
            StatusCode::FORBIDDEN
        );

        let mut headers = HeaderMap::new();
        headers.insert("x-ivnc-remote", "1".parse().unwrap());
        assert_eq!(
            endpoint_access_status(&headers, true).unwrap_err(),
            StatusCode::FORBIDDEN
        );
    }

    #[tokio::test]
    async fn late_end_of_an_older_lease_leaves_the_current_one_alone() {
        let fixture = fixture().await;
        let (port, mut events) = fixture.connect().await;
        let AcquireOutcome::Acquired(lease) = port.acquire().await.unwrap() else {
            panic!("fresh port is busy");
        };
        let ended = |lease| {
            protocol::text(&ServerMessage::LeaseEnded {
                lease,
                reason: crate::compositor::agent_seat::LeaseEndReason::Released,
            })
            .unwrap()
        };
        handle_server_text(&port.inner, &ended(lease.id() + 1)).unwrap();
        assert!(matches!(
            next_event(&mut events).await,
            AgentPortEvent::LeaseEnded { lease: other, .. } if other != lease.id()
        ));
        port.act(
            1,
            0,
            None,
            AgentAction::Key {
                keysyms: vec![0x61],
            },
        )
        .await
        .unwrap();
        handle_server_text(&port.inner, &ended(lease.id())).unwrap();
        assert!(matches!(
            port.act(
                2,
                0,
                None,
                AgentAction::Key {
                    keysyms: vec![0x61]
                }
            )
            .await,
            Err(AgentError::NoLease)
        ));
        fixture.stop();
    }

    #[tokio::test]
    async fn closing_message_reports_open_commands_before_one_closed() {
        let fixture = fixture().await;
        fixture.fake.hold_acts.store(true, Ordering::Relaxed);
        let (port, mut events) = fixture.connect().await;
        let _lease = port.acquire().await.unwrap();
        port.act(
            3,
            0,
            None,
            AgentAction::Key {
                keysyms: vec![0x61],
            },
        )
        .await
        .unwrap();
        let closed = protocol::text(&ServerMessage::Closed).unwrap();
        handle_server_text(&port.inner, &closed).unwrap();
        assert_eq!(
            next_event(&mut events).await,
            AgentPortEvent::Result {
                command: 3,
                result: ActionResult::Unknown
            }
        );
        assert_eq!(next_event(&mut events).await, AgentPortEvent::Closed);
        assert!(events.recv().await.is_none());
        fixture.stop();
    }
}
