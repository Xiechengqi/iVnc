use super::{
    engine::{Engine, EngineError, EngineErrorKind, EngineEvent},
    images::Said,
    port::{AcquireOutcome, AgentError, AgentEvents, AgentPort, AgentPortEvent},
    service::{CloseOutcome, PortReplacement, Targets, TaskConnect},
    store::{im::Receipt, AgentStore},
    task::{
        AcquireInput, Annotation, CursorKind, Effect, FetchSuccess, Input, Target, TaskMachine,
        TaskSettings, TaskState, TaskView,
    },
};
use crate::compositor::{agent_seat::AgentAction, observer::NormalizedRect};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, VecDeque},
    future::Future,
    sync::Arc,
    time::Instant,
};
use tokio::{
    sync::{broadcast, mpsc, watch},
    task::JoinHandle,
};

const CURSOR_CAPACITY: usize = 64;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct CursorUpdate {
    #[serde(skip)]
    pub(super) target: Target,
    pub x: f64,
    pub y: f64,
    pub kind: CursorKind,
}

pub struct TaskHandle {
    control: mpsc::UnboundedSender<Control>,
    pub(super) engine: watch::Receiver<Engine>,
    pub view: watch::Receiver<TaskView>,
    cursor: broadcast::Sender<CursorUpdate>,
    finished: watch::Receiver<bool>,
    join: JoinHandle<()>,
}

impl TaskHandle {
    pub(super) fn continue_with(
        &self,
        said: Option<Said>,
        zone: Option<String>,
        model: Option<(TaskSettings, Engine)>,
    ) {
        self.continue_from(said, zone, model, None);
    }

    pub(super) fn continue_from(
        &self,
        said: Option<Said>,
        zone: Option<String>,
        model: Option<(TaskSettings, Engine)>,
        receipt: Option<Arc<Receipt>>,
    ) {
        let _ = self.control.send(Control::Continue {
            said,
            zone,
            model,
            receipt,
        });
    }

    pub(super) fn im_stop(&self, receipt: Arc<Receipt>) {
        let _ = self.control.send(Control::ImStop(receipt));
    }

    pub fn say(&self, text: impl Into<String>) {
        let _ = self.control.send(Control::Say(text.into()));
    }

    pub fn pause(&self) {
        let _ = self.control.send(Control::Pause);
    }

    pub fn resume(&self) {
        let _ = self.control.send(Control::Resume);
    }

    pub fn stop(&self) {
        let _ = self.control.send(Control::Stop);
    }

    pub(super) fn shutdown(&self) {
        let _ = self.control.send(Control::Shutdown);
    }

    pub fn cursor(&self) -> broadcast::Receiver<CursorUpdate> {
        self.cursor.subscribe()
    }

    pub fn is_finished(&self) -> bool {
        *self.finished.borrow() || self.join.is_finished()
    }

    pub async fn wait(&self) {
        if self.is_finished() {
            return;
        }
        let mut finished = self.finished.clone();
        loop {
            if finished.changed().await.is_err() || *finished.borrow() {
                return;
            }
        }
    }
}

impl Drop for TaskHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

enum Control {
    Continue {
        said: Option<Said>,
        zone: Option<String>,
        model: Option<(TaskSettings, Engine)>,
        receipt: Option<Arc<Receipt>>,
    },
    ImStop(Arc<Receipt>),
    Say(String),
    Pause,
    Resume,
    Stop,
    Shutdown,
}

#[derive(Debug)]
enum PortMessage {
    Event { port: u64, event: AgentPortEvent },
    Ended { port: u64 },
}

enum OpMessage {
    App {
        input: Input,
        port: Option<PortReplacement>,
    },
    Connected {
        connect: u64,
        epoch: u64,
        result: Result<(AgentPort, AgentEvents), AcquireInput>,
    },
    LeaseDone {
        port: u64,
        operation: u64,
        completion: LeaseCompletion,
    },
    FetchDone {
        port: u64,
        operation: u64,
        epoch: u64,
        round: u64,
        result: Result<super::task::FetchSuccess, String>,
    },
    ActDone {
        port: u64,
        operation: u64,
        epoch: u64,
        turn: u64,
        command: u64,
        result: Result<(), String>,
    },
}

impl OpMessage {
    fn closed(epoch: u64, result: Result<String, String>) -> Self {
        Self::App {
            input: Input::Closed { epoch, result },
            port: None,
        }
    }
}

enum LeaseCompletion {
    Acquire {
        epoch: u64,
        result: Result<AcquireOutcome, AgentError>,
    },
    Release {
        lease: u64,
    },
}

#[derive(Debug)]
struct EngineMessage {
    epoch: u64,
    turn: u64,
    event: EngineEvent,
    timing: super::engine::TurnTiming,
}

#[derive(Clone, Copy, Debug)]
enum LeaseOp {
    Acquire { epoch: u64 },
    Release { lease: u64 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PortTaskKind {
    Lease,
    Fetch,
    Act,
}

struct HeldLease {
    _lease: super::port::AgentLease,
    port: u64,
}

struct PortState {
    id: u64,
    port: Arc<AgentPort>,
    lease_queue: VecDeque<LeaseOp>,
    lease_active: bool,
    active_acquire: bool,
    tasks: HashMap<u64, (PortTaskKind, JoinHandle<()>)>,
    events: JoinHandle<()>,
}

struct TurnEntry {
    task: JoinHandle<()>,
}

struct ConnectEntry {
    epoch: u64,
    task: JoinHandle<()>,
}

pub fn spawn<C, F>(
    id: u64,
    text: impl Into<String>,
    settings: TaskSettings,
    engine: Engine,
    connect: C,
) -> TaskHandle
where
    C: Fn() -> F + Send + Sync + 'static,
    F: Future<Output = Result<(AgentPort, AgentEvents), AgentError>> + Send + 'static,
{
    let connect: TaskConnect = Arc::new(move || Box::pin(connect()));
    let targets = Targets {
        allowed: None,
        apps: None,
        connector: Arc::new(move |_| Arc::clone(&connect)),
    };
    spawn_task(id, text.into(), settings, engine, Target::Desktop, targets)
}

pub(super) fn spawn_task(
    id: u64,
    text: String,
    settings: TaskSettings,
    engine: Engine,
    target: Target,
    targets: Targets,
) -> TaskHandle {
    let machine = TaskMachine::for_target(
        id,
        settings,
        target,
        targets.apps.is_some(),
        super::service::timestamp(),
    );
    spawn_machine(machine, Input::Start { text }, engine, targets, None, None)
}

pub(super) fn spawn_machine(
    mut machine: TaskMachine,
    input: Input,
    engine: Engine,
    targets: Targets,
    store: Option<Arc<AgentStore>>,
    annotations: Option<broadcast::Sender<Annotation>>,
) -> TaskHandle {
    let started_at = now();
    if store.is_some() {
        machine.allow_remember();
    }
    let initial = machine.handle(input, started_at);
    spawn_prepared(
        machine,
        (started_at, initial),
        engine,
        targets,
        store,
        annotations,
    )
}

// A durable caller can commit the initial Save before any effects run.
pub(super) fn spawn_prepared(
    machine: TaskMachine,
    (started_at, initial): (Instant, Vec<Effect>),
    engine: Engine,
    targets: Targets,
    store: Option<Arc<AgentStore>>,
    annotations: Option<broadcast::Sender<Annotation>>,
) -> TaskHandle {
    let initial_view = machine.view(started_at);
    let (view_tx, view) = watch::channel(initial_view);
    let (engine_tx, engine) = watch::channel(engine);
    let (cursor, _) = broadcast::channel(CURSOR_CAPACITY);
    let (finished_tx, finished) = watch::channel(false);
    let (control_tx, control_rx) = mpsc::unbounded_channel();
    let mut runner = Runner::new(
        store,
        machine,
        engine_tx,
        targets,
        view_tx,
        cursor.clone(),
        annotations,
        finished_tx,
        control_tx.clone(),
        control_rx,
    );
    runner.execute_effects(initial);
    let join = tokio::spawn(runner.run());
    TaskHandle {
        control: control_tx,
        engine,
        view,
        cursor,
        finished,
        join,
    }
}

struct Runner {
    store: Option<Arc<AgentStore>>,
    machine: TaskMachine,
    engine: watch::Sender<Engine>,
    targets: Targets,
    app_task: Option<JoinHandle<()>>,
    replacement: Option<PortReplacement>,
    pending_acquire: Option<u64>,
    view_tx: watch::Sender<TaskView>,
    cursor_tx: broadcast::Sender<CursorUpdate>,
    annotations: Option<broadcast::Sender<Annotation>>,
    finished_tx: watch::Sender<bool>,
    _control_tx: mpsc::UnboundedSender<Control>,
    control_rx: mpsc::UnboundedReceiver<Control>,
    port_tx: mpsc::UnboundedSender<PortMessage>,
    port_rx: mpsc::UnboundedReceiver<PortMessage>,
    op_tx: mpsc::UnboundedSender<OpMessage>,
    op_rx: mpsc::UnboundedReceiver<OpMessage>,
    engine_tx: mpsc::UnboundedSender<EngineMessage>,
    engine_rx: mpsc::UnboundedReceiver<EngineMessage>,
    port: Option<PortState>,
    leases: HashMap<u64, HeldLease>,
    early_events: Vec<(u64, AgentPortEvent)>,
    turns: HashMap<u64, TurnEntry>,
    connects: HashMap<u64, ConnectEntry>,
    next_port: u64,
    next_connect: u64,
    next_operation: u64,
    terminal: bool,
    cleanup_started: bool,
    last_cursor: Option<(f64, f64)>,
}

impl Runner {
    fn new(
        store: Option<Arc<AgentStore>>,
        machine: TaskMachine,
        engine: watch::Sender<Engine>,
        targets: Targets,
        view_tx: watch::Sender<TaskView>,
        cursor_tx: broadcast::Sender<CursorUpdate>,
        annotations: Option<broadcast::Sender<Annotation>>,
        finished_tx: watch::Sender<bool>,
        _control_tx: mpsc::UnboundedSender<Control>,
        control_rx: mpsc::UnboundedReceiver<Control>,
    ) -> Self {
        let (port_tx, port_rx) = mpsc::unbounded_channel();
        let (op_tx, op_rx) = mpsc::unbounded_channel();
        let (engine_tx, engine_rx) = mpsc::unbounded_channel();
        Self {
            store,
            machine,
            engine,
            targets,
            app_task: None,
            replacement: None,
            pending_acquire: None,
            view_tx,
            cursor_tx,
            annotations,
            finished_tx,
            _control_tx: _control_tx,
            control_rx,
            port_tx,
            port_rx,
            op_tx,
            op_rx,
            engine_tx,
            engine_rx,
            port: None,
            leases: HashMap::new(),
            early_events: Vec::new(),
            turns: HashMap::new(),
            connects: HashMap::new(),
            next_port: 1,
            next_connect: 1,
            next_operation: 1,
            terminal: false,
            cleanup_started: false,
            last_cursor: None,
        }
    }
}

/// Tokio's clock, so that the machine and the sleeps in the loop agree.
fn now() -> Instant {
    tokio::time::Instant::now().into_std()
}

/// First the pixels the desktop shows now. Only if they are still what the
/// model saw is it worth asking for more of them.
async fn keep_picture(
    port: Option<Arc<AgentPort>>,
    picture: crate::compositor::observer::Picture,
    rect: NormalizedRect,
    sharp: bool,
) -> Result<super::pictures::Kept, String> {
    use super::{pictures::Crop, protocol::Exact};
    async fn blocking<T: Send + 'static>(
        f: impl FnOnce() -> T + Send + 'static,
    ) -> Result<T, String> {
        tokio::task::spawn_blocking(f)
            .await
            .map_err(|_| "cannot crop picture".into())
    }
    let (side, frame) = (picture.width.max(picture.height), picture.frame);
    let mut crop = blocking(move || Crop::new(picture, rect)).await??;
    if let Some(port) = port {
        let region = crop.region();
        for sharp in [None, Some(frame)].into_iter().take(1 + usize::from(sharp)) {
            let Ok(got) = port.fetch_exact(side, Exact { region, sharp }).await else {
                break;
            };
            let taken;
            (crop, taken) = blocking(move || {
                let taken = crop.offer(&got, sharp.is_some());
                (crop, taken)
            })
            .await?;
            if !taken {
                break;
            }
        }
    }
    blocking(move || crop.finish()).await?
}

async fn send_native(
    port: Arc<AgentPort>,
    picture: crate::compositor::observer::Picture,
    tx: mpsc::UnboundedSender<OpMessage>,
) {
    let side = picture.width.max(picture.height);
    // A region fetch leaves the change detector's full-screen reference alone.
    let Ok(full) = port.fetch(side, Some(super::protocol::WHOLE)).await else {
        return;
    };
    if full.frame == picture.frame {
        let _ = tx.send(OpMessage::App {
            input: Input::Native {
                reduced: picture.jpeg,
                jpeg: full.jpeg,
            },
            port: None,
        });
    }
}

async fn fetch_pair(
    port: Arc<AgentPort>,
    max_side: u32,
    zoom: Option<NormalizedRect>,
) -> Result<FetchSuccess, String> {
    let Some(region) = zoom else {
        return port
            .fetch(max_side, None)
            .await
            .map(|picture| FetchSuccess {
                picture,
                zoom: None,
                running_apps: None,
            })
            .map_err(|error| error.to_string());
    };

    let first = tokio::join!(
        port.fetch(max_side, None),
        port.fetch(max_side, Some(region))
    );
    match combine_pictures(first) {
        Ok((picture, zoom_picture)) if picture.frame == zoom_picture.frame => {
            return Ok(FetchSuccess {
                picture,
                zoom: Some(zoom_picture),
                running_apps: None,
            });
        }
        Ok(_) => {}
        Err(error) => return Err(error),
    }

    let second = tokio::join!(
        port.fetch(max_side, None),
        port.fetch(max_side, Some(region))
    );
    let (picture, zoom_picture) = combine_pictures(second)?;
    Ok(FetchSuccess {
        picture,
        zoom: Some(zoom_picture),
        running_apps: None,
    })
}

fn combine_pictures(
    pair: (
        Result<crate::compositor::observer::Picture, AgentError>,
        Result<crate::compositor::observer::Picture, AgentError>,
    ),
) -> Result<
    (
        crate::compositor::observer::Picture,
        crate::compositor::observer::Picture,
    ),
    String,
> {
    match pair {
        (Ok(picture), Ok(zoom)) => Ok((picture, zoom)),
        (Err(error), _) | (_, Err(error)) => Err(error.to_string()),
    }
}

impl Runner {
    async fn run(mut self) {
        // Includes a fresh task, a follow-up and a restored continuation.
        self.machine
            .set_skills(self.targets.skills(&self.machine.target).await);
        // Connect in parallel, but let the first request see the list even
        // when there's no target and the connection result is immediate.
        let targets = self.targets.clone();
        let target = self.machine.target.clone();
        let mut access = targets.allowed.as_ref().map(watch::Sender::subscribe);
        let mut listing = targets.apps.is_some();
        let initial_apps = targets.list_with_apps(&target, self.machine.is_first_turn());
        tokio::pin!(initial_apps);
        loop {
            if self.finish_if_ready() {
                break;
            }
            if let Some(ids) = access
                .as_mut()
                .filter(|ids| ids.has_changed().unwrap_or(false))
            {
                ids.borrow_and_update();
                if !targets.permits(&self.machine.target) {
                    self.handle_machine_input(Input::Stop);
                    continue;
                }
                self.machine
                    .set_skills(targets.skills(&self.machine.target).await);
                self.machine
                    .listed_apps
                    .retain(|app| targets.allows(&app.id));
                if listing || self.machine.initial_apps.is_some() {
                    listing = true;
                    initial_apps.set(targets.list_with_apps(&target, self.machine.is_first_turn()));
                }
            }
            // Every new skills snapshot invalidates the previous app's facts,
            // including a return to the list when a window closes itself.
            if self.machine.needs_memories() {
                let (text, names) = self
                    .targets
                    .memories(&self.machine.target, self.store.as_ref())
                    .await;
                self.machine.set_memories(text, names);
            }
            if let Some(text) = self.machine.take_own_request() {
                if let Some(notice) = self.targets.own_notice(text, self.store.as_ref()).await {
                    self.machine.set_own_list(notice);
                }
            }
            if let Some(schedule) = self.machine.pending_schedule() {
                let store = self.store.clone();
                let task = self.view_tx.borrow().id;
                let failed =
                    || crate::apps::error::ApiError::new("schedule_io", "Cannot save schedule");
                let result = tokio::task::spawn_blocking(move || {
                    store.ok_or_else(failed)?.create_schedule(task, schedule)
                })
                .await
                .unwrap_or_else(|_| Err(failed()));
                self.machine.schedule_saved(result);
                self.handle_machine_input(Input::Tick);
                continue;
            }
            if let Some(mut write) = self.machine.pending_memory() {
                // Keep the task's own background save out of the middle of this reply.
                loop {
                    let outcome = self.targets.remember(self.store.as_ref(), write).await;
                    self.machine.remembered(outcome);
                    let Some(next) = self.machine.pending_memory() else {
                        break;
                    };
                    write = next;
                }
                self.handle_machine_input(Input::Tick);
                continue;
            }
            let deadline = self.machine.next_deadline();
            let deadline_sleep = async move {
                if let Some(deadline) = deadline {
                    tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)).await;
                } else {
                    std::future::pending::<()>().await;
                }
            };
            tokio::pin!(deadline_sleep);
            tokio::select! {
                biased;
                control = self.control_rx.recv() => {
                    if let Some(control) = control {
                        self.handle_control(control).await;
                    }
                }
                message = self.port_rx.recv() => {
                    if let Some(message) = message {
                        self.handle_port_message(message);
                    }
                }
                result = &mut initial_apps, if listing => {
                    self.machine.initial_apps = Some(match result {
                        Ok((text, apps, with_windows)) => {
                            self.machine.listed_apps = apps;
                            self.machine.windows_seen.extend(with_windows);
                            text
                        }
                        Err(error) => format!("Cannot list applications: {error}"),
                    });
                    listing = false;
                }
                message = self.op_rx.recv(), if !listing => {
                    if let Some(message) = message {
                        self.handle_op_message(message);
                    }
                }
                _ = &mut deadline_sleep => {
                    self.handle_machine_input(Input::Tick);
                }
                message = self.engine_rx.recv() => {
                    if let Some(message) = message {
                        self.handle_engine_message(message);
                    }
                }
            }
        }
        let _ = self.finished_tx.send(true);
    }

    async fn handle_control(&mut self, control: Control) {
        let input = match control {
            Control::Continue {
                said,
                zone,
                model,
                receipt,
            } => {
                // Another browser may already have resumed. Apply both halves before
                // the machine can emit any effects for this resume or correction.
                if self.machine.is_paused() {
                    let Some((settings, engine)) = model else {
                        return;
                    };
                    let changed = !self.engine.borrow().same_client(&engine);
                    self.machine.update_settings(settings, changed);
                    if changed {
                        for (_, entry) in self.turns.drain() {
                            entry.task.abort();
                        }
                        self.engine.send_replace(engine);
                    }
                }
                self.machine.im_receipt = receipt;
                said.map_or(Input::Resume, |said| {
                    self.machine.set_zone(zone);
                    self.machine.attach(said.images);
                    Input::Say { text: said.text }
                })
            }
            Control::Say(text) => {
                self.machine.set_zone(None);
                Input::Say { text }
            }
            Control::Pause => Input::Pause,
            Control::Resume => Input::Resume,
            Control::Stop => Input::Stop,
            Control::ImStop(receipt) => {
                self.machine.im_receipt = Some(receipt);
                Input::Stop
            }
            Control::Shutdown => {
                // Release the lease without turning a restart into a user stop.
                if !self.terminal {
                    self.store = None;
                }
                Input::Stop
            }
        };
        if self.machine.is_paused() && matches!(input, Input::Say { .. } | Input::Resume) {
            self.machine
                .set_skills(self.targets.skills(&self.machine.target).await);
        }
        self.handle_machine_input(input);
    }

    fn handle_machine_input(&mut self, input: Input) {
        let effects = self.machine.handle(input, now());
        self.execute_effects(effects);
    }

    fn handle_port_message(&mut self, message: PortMessage) {
        // Until input is released, the person can still take over the app
        // we're about to stop. Never apply its screen or exit to the list.
        if self.replacement.is_some()
            && !matches!(
                (&self.replacement, &message),
                (
                    Some(PortReplacement::List),
                    PortMessage::Event {
                        event: AgentPortEvent::Preempted { .. } | AgentPortEvent::StopRequested,
                        ..
                    }
                )
            )
        {
            return;
        }
        match message {
            PortMessage::Event { port, event } => {
                if self.port.as_ref().is_none_or(|state| state.id != port) {
                    return;
                }
                let closed = matches!(event, AgentPortEvent::Closed);
                let lease_ended = match &event {
                    AgentPortEvent::LeaseEnded { lease, .. } => Some(*lease),
                    _ => None,
                };
                if let Some(lease) = lease_ended {
                    self.leases.remove(&lease);
                }
                self.keep_early_event(&event);
                let target_before = self.machine.target.clone();
                let effects = self.machine.handle(Input::Port(event), now());
                // A closed lease can return the task to the application list
                // before this port's final Closed event arrives.
                if closed || (target_before != Target::None && self.machine.target == Target::None)
                {
                    self.close_port(port);
                }
                self.execute_effects(effects);
            }
            PortMessage::Ended { port } => {
                if self.port.as_ref().is_none_or(|state| state.id != port) {
                    return;
                }
                let effects = self
                    .machine
                    .handle(Input::Port(AgentPortEvent::Closed), now());
                self.close_port(port);
                self.execute_effects(effects);
            }
        }
    }

    fn handle_op_message(&mut self, message: OpMessage) {
        match message {
            OpMessage::App { mut input, port } => {
                // An app can be revoked while the new worker is connecting.
                if let Input::Retargeted { result, .. } = &mut input {
                    if matches!(result, Ok(Some(next)) if !self.targets.permits(&next.target)) {
                        *result = Err("Application not available".into());
                    }
                }
                let effects = self.machine.handle(input, now());
                if effects
                    .iter()
                    .any(|effect| matches!(effect, Effect::ReplacePort { .. }))
                {
                    self.replacement = port;
                }
                self.execute_effects(effects);
            }
            OpMessage::Connected {
                connect,
                epoch,
                result,
            } => self.handle_connected(connect, epoch, result),
            OpMessage::LeaseDone {
                port,
                operation,
                completion,
            } => self.handle_lease_done(port, operation, completion),
            OpMessage::FetchDone {
                port,
                operation,
                epoch,
                round,
                result,
            } => {
                if self.complete_port_task(port, operation) {
                    self.handle_machine_input(Input::Fetch {
                        epoch,
                        round,
                        result,
                    });
                }
            }
            OpMessage::ActDone {
                port,
                operation,
                epoch,
                turn,
                command,
                result,
            } => {
                if self.complete_port_task(port, operation) {
                    self.handle_machine_input(Input::ActSend {
                        epoch,
                        turn,
                        command,
                        result,
                    });
                }
            }
        }
    }

    fn handle_connected(
        &mut self,
        connect: u64,
        epoch: u64,
        result: Result<(AgentPort, AgentEvents), AcquireInput>,
    ) {
        if self.connects.remove(&connect).is_none() {
            return;
        }
        match result {
            Ok((port, events)) => {
                let port_id = if let Some(port) = self.port.as_ref() {
                    port.id
                } else {
                    self.install_port(port, events)
                };
                self.queue_lease_op(port_id, LeaseOp::Acquire { epoch });
                self.pump_lease_ops(port_id);
            }
            Err(result) => self.handle_machine_input(Input::Acquire { epoch, result }),
        }
    }

    fn handle_lease_done(&mut self, port_id: u64, operation: u64, completion: LeaseCompletion) {
        if !self.complete_port_task(port_id, operation) {
            return;
        }
        if let Some(port) = self.port.as_mut().filter(|port| port.id == port_id) {
            port.lease_active = false;
            port.active_acquire = false;
        } else {
            return;
        }
        let mut acquired = None;
        let input = match completion {
            LeaseCompletion::Acquire { epoch, result } => {
                let result = match result {
                    Ok(AcquireOutcome::Acquired(lease)) => {
                        let id = lease.id();
                        self.leases.insert(
                            id,
                            HeldLease {
                                _lease: lease,
                                port: port_id,
                            },
                        );
                        acquired = Some(id);
                        AcquireInput::Acquired { lease: id }
                    }
                    Ok(AcquireOutcome::Busy) => AcquireInput::Busy,
                    Err(error) => AcquireInput::Failed(error.to_string()),
                };
                Some(Input::Acquire { epoch, result })
            }
            LeaseCompletion::Release { lease, .. } => {
                self.leases.remove(&lease);
                None
            }
        };
        if let Some(input) = input {
            self.handle_machine_input(input);
        }
        for (lease, event) in std::mem::take(&mut self.early_events) {
            if acquired == Some(lease) {
                self.handle_port_message(PortMessage::Event {
                    port: port_id,
                    event,
                });
            }
        }
        self.pump_lease_ops(port_id);
        self.finish_replacement();
    }

    /// Events and acquire results come through different channels. What happened to
    /// a lease before its acquire result was handled is delivered again after it.
    fn keep_early_event(&mut self, event: &AgentPortEvent) {
        let lease = match event {
            AgentPortEvent::Preempted { lease, .. } | AgentPortEvent::LeaseEnded { lease, .. } => {
                *lease
            }
            _ => return,
        };
        if self.port.as_ref().is_some_and(|port| port.active_acquire)
            && !self.leases.contains_key(&lease)
        {
            self.early_events.push((lease, event.clone()));
        }
    }

    fn complete_port_task(&mut self, port_id: u64, operation: u64) -> bool {
        if operation == 0 {
            return true;
        }
        let Some(port) = self.port.as_mut().filter(|port| port.id == port_id) else {
            return false;
        };
        port.tasks.remove(&operation);
        true
    }

    fn fetch(&mut self, epoch: u64, round: u64, max_side: u32, zoom: Option<NormalizedRect>) {
        let Some((port_id, port)) = self
            .port
            .as_ref()
            .map(|state| (state.id, Arc::clone(&state.port)))
        else {
            let _ = self.op_tx.send(OpMessage::FetchDone {
                port: 0,
                operation: 0,
                epoch,
                round,
                result: Err("the application connection is not open".into()),
            });
            return;
        };
        let operation = self.next_operation;
        self.next_operation += 1;
        let tx = self.op_tx.clone();
        let targets = self.targets.clone();
        let current = self.machine.target.clone();
        let query_apps = targets.apps.is_some();
        let prepare_picture = self.machine.prepare_picture();
        let task = tokio::spawn(async move {
            let running_apps = query_apps
                .then(|| tokio::task::spawn_blocking(move || targets.running_apps(&current)));
            let (mut result, running_apps) =
                tokio::join!(fetch_pair(Arc::clone(&port), max_side, zoom), async move {
                    match running_apps {
                        Some(query) => Some(
                            query
                                .await
                                .map_err(|error| error.to_string())
                                .and_then(|result| result),
                        ),
                        None => None,
                    }
                });
            if let Ok(success) = &mut result {
                success.running_apps = running_apps;
                if let Some(prepare) = prepare_picture {
                    let picture = success.picture.clone();
                    let _ = tokio::task::spawn_blocking(move || prepare(picture)).await;
                }
            }
            let picture = result.as_ref().ok().map(|success| success.picture.clone());
            let _ = tx.send(OpMessage::FetchDone {
                port: port_id,
                operation,
                epoch,
                round,
                result,
            });
            // After the model has its picture, so that it never waits for this one.
            if let Some(picture) = picture.filter(|p| p.image_width < p.width) {
                tokio::spawn(send_native(port, picture, tx));
            }
        });
        if let Some(state) = self.port.as_mut().filter(|state| state.id == port_id) {
            state.tasks.insert(operation, (PortTaskKind::Fetch, task));
        }
    }

    fn act(
        &mut self,
        epoch: u64,
        turn: u64,
        command: u64,
        frame: u64,
        focus: Option<uuid::Uuid>,
        action: AgentAction,
    ) {
        let Some((port_id, port)) = self
            .port
            .as_ref()
            .map(|state| (state.id, Arc::clone(&state.port)))
        else {
            let _ = self.op_tx.send(OpMessage::ActDone {
                port: 0,
                operation: 0,
                epoch,
                turn,
                command,
                result: Err("the application connection is not open".into()),
            });
            return;
        };
        let operation = self.next_operation;
        self.next_operation += 1;
        let tx = self.op_tx.clone();
        let task = tokio::spawn(async move {
            let result = port
                .act(command, frame, focus, action)
                .await
                .map_err(|error| error.to_string());
            let _ = tx.send(OpMessage::ActDone {
                port: port_id,
                operation,
                epoch,
                turn,
                command,
                result,
            });
        });
        if let Some(state) = self.port.as_mut().filter(|state| state.id == port_id) {
            state.tasks.insert(operation, (PortTaskKind::Act, task));
        }
    }

    fn start_turn(&mut self, epoch: u64, turn_number: u64, request: super::engine::TurnRequest) {
        let mut turn =
            self.engine
                .borrow()
                .start_tagged(request, self.view_tx.borrow().id, turn_number);
        let tx = self.engine_tx.clone();
        let task = tokio::spawn(async move {
            loop {
                let next = turn.next().await;
                let timing = turn.timing();
                let Some(event) = next else {
                    let _ = tx.send(EngineMessage {
                        epoch,
                        turn: turn_number,
                        event: EngineEvent::Failed(EngineError {
                            kind: EngineErrorKind::Interrupted,
                            message: "the model response ended without a result".into(),
                            status: None,
                        }),
                        timing,
                    });
                    return;
                };
                let terminal = matches!(event, EngineEvent::Ended { .. } | EngineEvent::Failed(_));
                if tx
                    .send(EngineMessage {
                        epoch,
                        turn: turn_number,
                        event,
                        timing,
                    })
                    .is_err()
                    || terminal
                {
                    return;
                }
            }
        });
        self.turns.insert(turn_number, TurnEntry { task });
    }

    fn handle_engine_message(&mut self, message: EngineMessage) {
        if matches!(
            message.event,
            EngineEvent::Ended { .. } | EngineEvent::Failed(_)
        ) {
            self.turns.remove(&message.turn);
        }
        self.handle_machine_input(Input::Engine {
            epoch: message.epoch,
            turn: message.turn,
            event: message.event,
            timing: message.timing,
        });
    }

    fn execute_effects(&mut self, effects: Vec<Effect>) {
        for effect in effects {
            match effect {
                Effect::Keep {
                    turn,
                    picture,
                    rect,
                    sharp,
                } => {
                    let port = self.port.as_ref().map(|p| p.port.clone());
                    let tx = self.op_tx.clone();
                    tokio::spawn(async move {
                        let result = keep_picture(port, picture, rect, sharp).await;
                        let _ = tx.send(OpMessage::App {
                            input: Input::Kept { turn, result },
                            port: None,
                        });
                    });
                }
                Effect::List { epoch } => {
                    let targets = self.targets.clone();
                    let current = self.machine.target.clone();
                    let tx = self.op_tx.clone();
                    self.app_task = Some(tokio::spawn(async move {
                        let result = targets.list(&current, false).await;
                        let _ = tx.send(OpMessage::App {
                            input: Input::Listed { epoch, result },
                            port: None,
                        });
                    }));
                }
                Effect::ListOwn { epoch } => {
                    let targets = self.targets.clone();
                    let current = self.machine.target.clone();
                    let store = self.store.clone();
                    let tx = self.op_tx.clone();
                    self.app_task = Some(tokio::spawn(async move {
                        let result = targets.own_list(&current, store.as_ref()).await;
                        let _ = tx.send(OpMessage::App {
                            input: Input::Listed { epoch, result },
                            port: None,
                        });
                    }));
                }
                Effect::Close { epoch, name } => {
                    let targets = self.targets.clone();
                    let current = self.machine.target.clone();
                    let cleanup = self.machine.cleanup.clone();
                    let tx = self.op_tx.clone();
                    self.app_task = Some(tokio::spawn(async move {
                        let message = match targets.close(&current, &cleanup, &name).await {
                            Ok(CloseOutcome::Return(app, replacement, port)) => OpMessage::App {
                                input: Input::ReturningForClose {
                                    epoch,
                                    replacement,
                                    app,
                                },
                                port: Some(port),
                            },
                            Ok(CloseOutcome::Stopped(id)) => OpMessage::closed(epoch, Ok(id)),
                            Err(error) => OpMessage::closed(epoch, Err(error)),
                        };
                        let _ = tx.send(message);
                    }));
                }
                Effect::CheckApps { turn, text } => {
                    let targets = self.targets.clone();
                    let cleanup = self.machine.cleanup.clone();
                    let tx = self.op_tx.clone();
                    self.app_task = Some(tokio::task::spawn_blocking(move || {
                        let remaining = targets.remaining(&cleanup);
                        let _ = tx.send(OpMessage::App {
                            input: Input::AppsChecked {
                                turn,
                                text,
                                remaining,
                            },
                            port: None,
                        });
                    }));
                }
                Effect::CheckNoteReturn { epoch, name, id } => {
                    let targets = self.targets.clone();
                    let tx = self.op_tx.clone();
                    self.app_task = Some(tokio::task::spawn_blocking(move || {
                        let same_running_app = targets.is_running_app(&name, &id);
                        let _ = tx.send(OpMessage::App {
                            input: Input::NoteReturnChecked {
                                epoch,
                                same_running_app,
                            },
                            port: None,
                        });
                    }));
                }
                Effect::Retarget { epoch, name } => {
                    let targets = self.targets.clone();
                    let current = self.machine.target.clone();
                    let may_launch = self.machine.may_launch();
                    let connected = self.port.is_some();
                    let tx = self.op_tx.clone();
                    self.app_task = Some(tokio::spawn(async move {
                        let mut port = None;
                        let launched = tx.clone();
                        let result = targets
                            .retarget(
                                &current,
                                connected,
                                &name,
                                may_launch,
                                move |id, generation| {
                                    let _ = launched.send(OpMessage::App {
                                        input: Input::AppStarted { id, generation },
                                        port: None,
                                    });
                                },
                            )
                            .await
                            .map(|new| {
                                new.map(|(target, connection, events)| {
                                    port = Some(PortReplacement::Connected(connection, events));
                                    target
                                })
                            });
                        let _ = tx.send(OpMessage::App {
                            input: Input::Retargeted { epoch, result },
                            port,
                        });
                    }));
                }
                Effect::ReplacePort { .. } => {
                    self.last_cursor = None;
                    self.finish_replacement();
                }
                Effect::Acquire { epoch } => self.acquire(epoch),
                Effect::Release { lease } => self.release(lease),
                Effect::Fetch {
                    epoch,
                    round,
                    max_side,
                    zoom,
                } => self.fetch(epoch, round, max_side, zoom),
                Effect::RunningApps { epoch, round } => {
                    let targets = self.targets.clone();
                    let current = self.machine.target.clone();
                    let cleanup = self
                        .machine
                        .cleaning_up_at_list()
                        .then(|| self.machine.cleanup.clone());
                    let tx = self.op_tx.clone();
                    tokio::spawn(async move {
                        let (result, remaining) = tokio::task::spawn_blocking(move || {
                            let remaining = cleanup.map(|cleanup| targets.remaining(&cleanup));
                            (targets.running_apps(&current), remaining)
                        })
                        .await
                        .unwrap_or_else(|error| (Err(error.to_string()), None));
                        let _ = tx.send(OpMessage::App {
                            input: Input::RunningApps {
                                epoch,
                                round,
                                result,
                                remaining,
                            },
                            port: None,
                        });
                    });
                }
                Effect::StartTurn {
                    epoch,
                    turn,
                    request,
                } => self.start_turn(epoch, turn, request),
                Effect::CancelTurn { turn, .. } => {
                    if let Some(entry) = self.turns.remove(&turn) {
                        entry.task.abort();
                    }
                }
                Effect::Act {
                    epoch,
                    turn,
                    command,
                    frame,
                    focus,
                    action,
                } => self.act(epoch, turn, command, frame, focus, action),
                Effect::Save(record) => {
                    if let Some(store) = &self.store {
                        store.enqueue(record);
                    }
                }
                Effect::PublishView(view) => self.publish_view(*view),
                Effect::Annotate(mark) => {
                    if let Some(annotations) = &self.annotations {
                        let _ = annotations.send(mark);
                    }
                }
                Effect::PublishCursor { x, y, kind } => self.publish_cursor(x, y, kind),
            }
        }
        if !self.machine.waiting_for_app() {
            if let Some(task) = self.app_task.take() {
                task.abort();
            }
        }
    }

    fn finish_replacement(&mut self) {
        if self.lease_ops_pending() {
            return;
        }
        let Some(replacement) = self.replacement.take() else {
            return;
        };
        if let Some(old) = &self.port {
            self.close_port(old.id);
        }
        if let PortReplacement::Connected(port, events) = replacement {
            self.install_port(port, events);
        }
        // A control or timeout may have cancelled the close while the old lease drained.
        if let Some((epoch, app)) = self.machine.close_after_switch(now()) {
            let targets = self.targets.clone();
            let tx = self.op_tx.clone();
            self.app_task = Some(tokio::spawn(async move {
                let _ = tx.send(OpMessage::closed(epoch, targets.stop(app).await));
            }));
        }
        if let Some(epoch) = self.pending_acquire.take() {
            self.acquire(epoch);
        }
    }

    fn acquire(&mut self, epoch: u64) {
        if self.replacement.is_some() {
            self.pending_acquire = Some(epoch);
        } else if let Some(port) = self.port.as_ref().map(|port| port.id) {
            self.queue_lease_op(port, LeaseOp::Acquire { epoch });
            self.pump_lease_ops(port);
        } else {
            self.start_connect(epoch);
        }
    }

    fn release(&mut self, lease: u64) {
        let Some(port_id) = self.leases.get(&lease).map(|held| held.port) else {
            return;
        };
        if self.port.as_ref().is_some_and(|port| port.id == port_id) {
            self.queue_lease_op(port_id, LeaseOp::Release { lease });
            self.pump_lease_ops(port_id);
        }
    }

    fn start_connect(&mut self, epoch: u64) {
        if self.connects.values().any(|entry| entry.epoch == epoch) {
            return;
        }
        let stale: Vec<u64> = self
            .connects
            .iter()
            .filter_map(|(id, entry)| (entry.epoch != epoch).then_some(*id))
            .collect();
        for id in stale {
            if let Some(entry) = self.connects.remove(&id) {
                entry.task.abort();
            }
        }
        let id = self.next_connect;
        self.next_connect += 1;
        let targets = self.targets.clone();
        let target = self.machine.target.clone();
        let tx = self.op_tx.clone();
        let launch_app = std::mem::take(&mut self.machine.launch_app);
        let task = tokio::spawn(async move {
            let result = if launch_app {
                targets
                    .start_scheduled_app(&target)
                    .await
                    .map_err(AcquireInput::Failed)
            } else if let Some(reason) = targets.unavailable(&target) {
                Err(AcquireInput::Unavailable(reason))
            } else {
                (targets.connector)(&target)()
                    .await
                    .map_err(|error| AcquireInput::Failed(error.to_string()))
            };
            let _ = tx.send(OpMessage::Connected {
                connect: id,
                epoch,
                result,
            });
        });
        self.connects.insert(id, ConnectEntry { epoch, task });
    }

    fn install_port(&mut self, port: AgentPort, mut events: AgentEvents) -> u64 {
        if let Some(apps) = &self.targets.apps {
            self.machine.check_app_generation(|id| apps.generation(id));
        }
        let id = self.next_port;
        self.next_port += 1;
        let tx = self.port_tx.clone();
        let event_task = tokio::spawn(async move {
            while let Some(event) = events.recv().await {
                if tx.send(PortMessage::Event { port: id, event }).is_err() {
                    return;
                }
            }
            let _ = tx.send(PortMessage::Ended { port: id });
        });
        self.port = Some(PortState {
            id,
            port: Arc::new(port),
            lease_queue: VecDeque::new(),
            lease_active: false,
            active_acquire: false,
            tasks: HashMap::new(),
            events: event_task,
        });
        id
    }

    fn queue_lease_op(&mut self, port_id: u64, op: LeaseOp) {
        let Some(port) = self.port.as_mut().filter(|port| port.id == port_id) else {
            return;
        };
        if matches!(op, LeaseOp::Release { .. }) {
            let position = port
                .lease_queue
                .iter()
                .position(|queued| matches!(queued, LeaseOp::Acquire { .. }))
                .unwrap_or(port.lease_queue.len());
            port.lease_queue.insert(position, op);
        } else {
            port.lease_queue.push_back(op);
        }
    }

    fn pump_lease_ops(&mut self, port_id: u64) {
        let Some((port, op)) = ({
            let Some(state) = self.port.as_mut().filter(|state| state.id == port_id) else {
                return;
            };
            if state.lease_active {
                return;
            }
            let Some(op) = state.lease_queue.pop_front() else {
                return;
            };
            state.lease_active = true;
            state.active_acquire = matches!(op, LeaseOp::Acquire { .. });
            Some((Arc::clone(&state.port), op))
        }) else {
            return;
        };
        let operation = self.next_operation;
        self.next_operation += 1;
        let tx = self.op_tx.clone();
        let task = tokio::spawn(async move {
            let completion = match op {
                LeaseOp::Acquire { epoch } => LeaseCompletion::Acquire {
                    epoch,
                    result: port.acquire().await,
                },
                LeaseOp::Release { lease } => {
                    let _ = port.release().await;
                    LeaseCompletion::Release { lease }
                }
            };
            let _ = tx.send(OpMessage::LeaseDone {
                port: port_id,
                operation,
                completion,
            });
        });
        if let Some(state) = self.port.as_mut().filter(|state| state.id == port_id) {
            state.tasks.insert(operation, (PortTaskKind::Lease, task));
        }
    }

    fn publish_view(&mut self, view: TaskView) {
        if view.state != TaskState::Running || view.activity.is_none() {
            self.pending_acquire = None;
        }
        if view.state == TaskState::Paused {
            // Don't let an unsent action pick up the next lease on resume.
            self.cancel_port_work();
        } else if matches!(view.state, TaskState::Done | TaskState::Stopped) {
            self.terminal = true;
            self.begin_cleanup();
        }
        let _ = self.view_tx.send(view);
    }

    fn publish_cursor(&mut self, x: f64, y: f64, kind: CursorKind) {
        // A click usually lands where the preview already is and still has to show.
        if kind == CursorKind::Moving && self.last_cursor == Some((x, y)) {
            return;
        }
        self.last_cursor = Some((x, y));
        let _ = self.cursor_tx.send(CursorUpdate {
            target: self.machine.target.clone(),
            x,
            y,
            kind,
        });
    }

    fn close_port(&mut self, port: u64) {
        if self.port.as_ref().is_none_or(|state| state.id != port) {
            return;
        }
        if let Some(mut state) = self.port.take() {
            state.events.abort();
            for (_, (_, task)) in state.tasks.drain() {
                task.abort();
            }
        }
        self.leases.retain(|_, lease| lease.port != port);
        self.early_events.clear();
    }

    fn begin_cleanup(&mut self) {
        if self.cleanup_started {
            return;
        }
        self.cleanup_started = true;
        for (_, connect) in self.connects.drain() {
            connect.task.abort();
        }
        self.cancel_port_work();
    }

    fn cancel_port_work(&mut self) {
        if let Some(port) = self.port.as_mut() {
            port.lease_queue
                .retain(|op| matches!(op, LeaseOp::Release { .. }));
            port.tasks.retain(|_, (kind, task)| {
                if *kind != PortTaskKind::Lease {
                    task.abort();
                    return false;
                }
                true
            });
        }
    }

    fn lease_ops_pending(&self) -> bool {
        self.port.as_ref().is_some_and(|port| {
            port.lease_active || !port.lease_queue.is_empty() || port.active_acquire
        })
    }

    fn finish_if_ready(&mut self) -> bool {
        if !self.terminal || !self.turns.is_empty() || self.lease_ops_pending() {
            return false;
        }
        if let Some(port) = self.port.take() {
            port.events.abort();
            for (_, (_, task)) in port.tasks {
                task.abort();
            }
        }
        true
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::{
        super::engine::{ApiKind, EngineConfig, EngineTimeouts},
        super::port::{AgentLease, EventHub, TestPortBackend},
        super::task::PauseReason,
        *,
    };
    use crate::apps::{
        app::{AppStatus, AppType, ManagedApp},
        store::AppStore,
    };
    use crate::compositor::{
        agent_seat::ActionResult,
        observer::{Picture, SceneState, TextFocus},
    };
    use std::{
        future::Future,
        pin::Pin,
        sync::{
            atomic::{AtomicU64, AtomicUsize, Ordering},
            Mutex,
        },
        time::Duration,
    };
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::{TcpListener, TcpStream},
        sync::{mpsc, Notify},
        task::JoinHandle,
    };

    static NEXT_LEASE: AtomicU64 = AtomicU64::new(1);

    pub(crate) struct FakeApps {
        pub skills: Mutex<HashMap<String, crate::apps::skills::Snapshot>>,
        pub store: AppStore,
        runtimes: Mutex<HashMap<String, (AppStatus, Option<bool>)>>,
        pub windows: Mutex<HashMap<String, bool>>,
        pub launch_errors: Mutex<HashMap<String, String>>,
        pub endpoints: Mutex<HashMap<String, crate::remote::worker::Endpoint>>,
        pub title_requests: Mutex<Vec<String>>,
        generations: Mutex<HashMap<String, String>>,
        pub starting: Notify,
        pub ready: Notify,
        pub finished: Notify,
    }

    impl FakeApps {
        pub fn new() -> Arc<Self> {
            Arc::new(Self {
                store: AppStore::in_memory(),
                skills: Mutex::default(),
                runtimes: Mutex::default(),
                windows: Mutex::default(),
                launch_errors: Mutex::default(),
                endpoints: Mutex::default(),
                title_requests: Mutex::default(),
                generations: Mutex::default(),
                starting: Notify::new(),
                ready: Notify::new(),
                finished: Notify::new(),
            })
        }

        pub fn add(&self, id: &str, name: &str, status: AppStatus) {
            let mut app = ManagedApp::for_test(id, AppType::DesktopApp);
            app.name = name.into();
            self.store.add(&app).unwrap();
            self.set(
                id,
                status,
                matches!(status, AppStatus::Running | AppStatus::Starting).then_some(true),
            );
        }

        pub fn set(&self, id: &str, status: AppStatus, worker: Option<bool>) {
            let mut generations = self.generations.lock().unwrap();
            if status == AppStatus::Running && worker == Some(true) {
                generations.insert(id.into(), uuid::Uuid::new_v4().to_string());
            } else {
                generations.remove(id);
            }
            self.runtimes
                .lock()
                .unwrap()
                .insert(id.into(), (status, worker));
        }
    }

    impl super::super::service::Applications for FakeApps {
        fn store(&self) -> &AppStore {
            &self.store
        }

        fn skills(&self, id: &str) -> crate::apps::skills::Snapshot {
            self.skills
                .lock()
                .unwrap()
                .get(id)
                .cloned()
                .unwrap_or_default()
        }

        fn runtime(&self, id: &str) -> (AppStatus, Option<bool>) {
            self.runtimes
                .lock()
                .unwrap()
                .get(id)
                .copied()
                .unwrap_or((AppStatus::Stopped, None))
        }

        fn window_ready(&self, id: &str) -> Option<bool> {
            self.windows.lock().unwrap().get(id).copied()
        }

        fn launch_error(&self, id: &str) -> Option<String> {
            self.launch_errors.lock().unwrap().get(id).cloned()
        }

        fn generation(&self, id: &str) -> Option<String> {
            self.generations.lock().unwrap().get(id).cloned()
        }

        fn worker_endpoint(&self, id: &str) -> Option<crate::remote::worker::Endpoint> {
            self.title_requests.lock().unwrap().push(id.to_owned());
            self.endpoints.lock().unwrap().get(id).cloned()
        }

        fn stop(
            self: Arc<Self>,
            id: String,
            generation: String,
        ) -> futures::future::BoxFuture<'static, Result<(), String>> {
            Box::pin(async move {
                if self.generation(&id) != Some(generation) {
                    return Err("Application was stopped or restarted.".into());
                }
                self.set(&id, AppStatus::Stopped, None);
                Ok(())
            })
        }

        fn start(
            self: Arc<Self>,
            id: String,
        ) -> futures::future::BoxFuture<'static, Result<Option<String>, String>> {
            Box::pin(async move {
                self.set(&id, AppStatus::Starting, Some(true));
                self.starting.notify_one();
                self.ready.notified().await;
                self.set(&id, AppStatus::Running, Some(true));
                self.finished.notify_one();
                Ok(self.generation(&id))
            })
        }
    }

    #[derive(Clone)]
    struct Gate {
        held: watch::Sender<bool>,
    }

    impl Gate {
        fn new(held: bool) -> Self {
            Self {
                held: watch::channel(held).0,
            }
        }

        async fn wait(&self) {
            let mut receiver = self.held.subscribe();
            while *receiver.borrow() {
                if receiver.changed().await.is_err() {
                    return;
                }
            }
        }

        fn open(&self) {
            let _ = self.held.send(false);
        }
    }

    #[derive(Clone)]
    pub(crate) struct ScriptControls {
        lease: Option<u64>,
        acquire: Gate,
        release: Gate,
        fetch: Gate,
        preempt_on_acquire: bool,
        pub(crate) pictures: Arc<Mutex<VecDeque<Picture>>>,
    }

    impl Default for ScriptControls {
        fn default() -> Self {
            Self {
                lease: None,
                acquire: Gate::new(false),
                release: Gate::new(false),
                fetch: Gate::new(false),
                preempt_on_acquire: false,
                pictures: Arc::default(),
            }
        }
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    pub(crate) enum PortOp {
        AcquireStarted,
        AcquireFinished,
        ReleaseStarted,
        ReleaseFinished,
        FetchStarted {
            max_side: u32,
            region: Option<NormalizedRect>,
        },
        Act {
            command: u64,
            frame: u64,
            focus: Option<uuid::Uuid>,
            kind: &'static str,
        },
    }

    #[derive(Default)]
    struct ScriptState {
        ops: Vec<PortOp>,
        lease: Option<u64>,
    }

    pub(crate) struct ScriptedPort {
        hub: Arc<EventHub>,
        controls: ScriptControls,
        state: Mutex<ScriptState>,
        ops_changed: Notify,
    }

    impl ScriptedPort {
        pub(crate) fn new(controls: ScriptControls) -> Self {
            Self {
                hub: Arc::new(EventHub::default()),
                controls,
                state: Mutex::new(ScriptState::default()),
                ops_changed: Notify::new(),
            }
        }

        fn record(&self, op: PortOp) {
            self.state.lock().unwrap().ops.push(op);
            self.ops_changed.notify_one();
        }

        fn ops(&self) -> Vec<PortOp> {
            self.state.lock().unwrap().ops.clone()
        }

        async fn wait_ops(&self, mut done: impl FnMut(&[PortOp]) -> bool) {
            soon(async {
                loop {
                    if done(&self.state.lock().unwrap().ops) {
                        return;
                    }
                    self.ops_changed.notified().await;
                }
            })
            .await;
        }

        pub(crate) async fn wait_actions(&self, count: usize) {
            self.wait_ops(|ops| {
                ops.iter()
                    .filter(|op| matches!(op, PortOp::Act { .. }))
                    .count()
                    >= count
            })
            .await;
        }

        async fn wait_acquires(&self, count: usize) {
            self.wait_ops(|ops| {
                ops.iter()
                    .filter(|op| matches!(op, PortOp::AcquireStarted))
                    .count()
                    >= count
            })
            .await;
        }

        async fn wait_releases(&self, count: usize) {
            self.wait_ops(|ops| {
                ops.iter()
                    .filter(|op| matches!(op, PortOp::ReleaseStarted))
                    .count()
                    >= count
            })
            .await;
        }

        async fn wait_fetches(&self, count: usize) {
            self.wait_ops(|ops| {
                ops.iter()
                    .filter(|op| matches!(op, PortOp::FetchStarted { .. }))
                    .count()
                    >= count
            })
            .await;
        }

        fn actions(&self) -> Vec<PortOp> {
            self.ops()
                .into_iter()
                .filter(|op| matches!(op, PortOp::Act { .. }))
                .collect()
        }

        fn emit(&self, event: AgentPortEvent) {
            self.hub.emit(event);
        }

        pub(crate) fn result(&self, command: u64, result: ActionResult) {
            self.emit(AgentPortEvent::Result { command, result });
        }

        fn preempt(&self) {
            let lease = self.state.lock().unwrap().lease.unwrap_or(0);
            self.emit(AgentPortEvent::Preempted {
                lease,
                command: None,
                escape: true,
            });
        }

        pub(crate) fn close(&self) {
            self.emit(AgentPortEvent::Closed);
            self.hub.close();
        }
    }

    impl TestPortBackend for ScriptedPort {
        fn acquire<'a>(
            &'a self,
        ) -> Pin<Box<dyn Future<Output = Result<AcquireOutcome, AgentError>> + Send + 'a>> {
            Box::pin(async move {
                self.record(PortOp::AcquireStarted);
                self.controls.acquire.wait().await;
                let lease = self
                    .controls
                    .lease
                    .unwrap_or_else(|| NEXT_LEASE.fetch_add(1, Ordering::Relaxed));
                self.state.lock().unwrap().lease = Some(lease);
                self.record(PortOp::AcquireFinished);
                if self.controls.preempt_on_acquire {
                    self.preempt();
                    // Let the event reach the runner before the acquire result.
                    for _ in 0..20 {
                        tokio::task::yield_now().await;
                    }
                }
                Ok(AcquireOutcome::Acquired(AgentLease::new(lease)))
            })
        }

        fn renew<'a>(
            &'a self,
        ) -> Pin<Box<dyn Future<Output = Result<(), AgentError>> + Send + 'a>> {
            Box::pin(async { Ok(()) })
        }

        fn release<'a>(
            &'a self,
        ) -> Pin<Box<dyn Future<Output = Result<(), AgentError>> + Send + 'a>> {
            Box::pin(async move {
                self.record(PortOp::ReleaseStarted);
                self.controls.release.wait().await;
                self.state.lock().unwrap().lease = None;
                self.record(PortOp::ReleaseFinished);
                Ok(())
            })
        }

        fn act<'a>(
            &'a self,
            command: u64,
            frame: u64,
            focus: Option<uuid::Uuid>,
            action: AgentAction,
        ) -> Pin<Box<dyn Future<Output = Result<(), AgentError>> + Send + 'a>> {
            Box::pin(async move {
                let kind = match &action {
                    AgentAction::Move { .. } => "move",
                    AgentAction::Click { .. } => "click",
                    AgentAction::Drag { .. } => "drag",
                    AgentAction::Scroll { .. } => "scroll",
                    AgentAction::Key { .. } => "key",
                    AgentAction::ReplaceTab => "replacetab",
                    AgentAction::Open { .. } => "open",
                    AgentAction::SubmitAddress => "key",
                    AgentAction::ReadAll { .. } => "readall",
                    AgentAction::Type { .. } => "type",
                };
                self.record(PortOp::Act {
                    command,
                    frame,
                    focus,
                    kind,
                });
                Ok(())
            })
        }

        fn fetch<'a>(
            &'a self,
            max_side: u32,
            region: Option<NormalizedRect>,
        ) -> Pin<Box<dyn Future<Output = Result<Picture, AgentError>> + Send + 'a>> {
            Box::pin(async move {
                self.record(PortOp::FetchStarted { max_side, region });
                self.controls.fetch.wait().await;
                let next = self.controls.pictures.lock().unwrap().pop_front();
                Ok(next.unwrap_or_else(|| picture(1)))
            })
        }
    }

    pub(crate) struct PortFactory {
        controls: ScriptControls,
        scripts: Mutex<Vec<Arc<ScriptedPort>>>,
        connects: watch::Sender<usize>,
    }

    impl PortFactory {
        pub(crate) fn new(controls: ScriptControls) -> Self {
            Self {
                controls,
                scripts: Mutex::new(Vec::new()),
                connects: watch::channel(0).0,
            }
        }

        pub(crate) async fn wait_connects(&self, count: usize) {
            let mut receiver = self.connects.subscribe();
            soon(async move {
                while *receiver.borrow() < count {
                    if receiver.changed().await.is_err() {
                        return;
                    }
                }
            })
            .await;
        }

        pub(crate) fn script(&self, index: usize) -> Arc<ScriptedPort> {
            Arc::clone(&self.scripts.lock().unwrap()[index])
        }

        pub(crate) fn connect_count(&self) -> usize {
            self.scripts.lock().unwrap().len()
        }
    }

    pub(crate) fn factory_connector(
        factory: &Arc<PortFactory>,
    ) -> super::super::service::ConnectorFactory {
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

    pub(crate) async fn connect_port(
        factory: Arc<PortFactory>,
    ) -> Result<(AgentPort, AgentEvents), AgentError> {
        let script = Arc::new(ScriptedPort::new(factory.controls.clone()));
        let count = {
            let mut scripts = factory.scripts.lock().unwrap();
            scripts.push(Arc::clone(&script));
            scripts.len()
        };
        let _ = factory.connects.send(count);
        let events = AgentEvents {
            hub: Arc::clone(&script.hub),
        };
        Ok((AgentPort::Test(script), events))
    }

    pub(crate) async fn soon<T>(future: impl Future<Output = T>) -> T {
        tokio::time::timeout(Duration::from_secs(2), future)
            .await
            .expect("timed out waiting for runner test condition")
    }

    pub(crate) fn picture(frame: u64) -> Picture {
        Picture {
            jpeg: Arc::from(&[1, 2, 3][..]),
            frame,
            width: 1000,
            height: 1000,
            scale: 1.0,
            image_width: 1000,
            image_height: 1000,
            scene: SceneState {
                focused_window_title: Some("window".into()),
                focused_window_key: Some(uuid::Uuid::from_u128(10)),
                window_count: 1,
                text_focus: TextFocus::Text,
                can_read_page: true,
                cursor_shape: None,
                blank: false,
            },
        }
    }

    #[derive(Clone)]
    pub(crate) struct RecordedRequest {
        method: String,
        pub(crate) path: String,
        pub(crate) authorization: Option<String>,
        body: Vec<u8>,
    }

    impl RecordedRequest {
        pub(crate) fn json(&self) -> serde_json::Value {
            serde_json::from_slice(&self.body).unwrap()
        }
    }

    async fn read_request(stream: &mut TcpStream) -> Option<RecordedRequest> {
        let mut bytes = Vec::new();
        let mut scratch = [0u8; 8192];
        let header_end = loop {
            if let Some(position) = bytes
                .windows(4)
                .position(|window| window == b"\r\n\r\n")
                .map(|position| position + 4)
            {
                break position;
            }
            if bytes.len() > 64 * 1024 {
                return None;
            }
            let read = stream.read(&mut scratch).await.ok()?;
            if read == 0 {
                return None;
            }
            bytes.extend_from_slice(&scratch[..read]);
        };
        let head = std::str::from_utf8(&bytes[..header_end]).ok()?.to_string();
        let mut lines = head.split("\r\n");
        let mut request_line = lines.next()?.split_whitespace();
        let method = request_line.next()?.to_string();
        let path = request_line.next()?.to_string();
        let headers: Vec<(String, String)> = lines
            .filter(|line| !line.is_empty())
            .filter_map(|line| {
                let (name, value) = line.split_once(':')?;
                Some((name.trim().to_string(), value.trim().to_string()))
            })
            .collect();
        let length = headers
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
            .and_then(|(_, value)| value.parse::<usize>().ok())
            .unwrap_or(0);
        while bytes.len() < header_end + length {
            let read = stream.read(&mut scratch).await.ok()?;
            if read == 0 {
                return None;
            }
            bytes.extend_from_slice(&scratch[..read]);
        }
        Some(RecordedRequest {
            method,
            path,
            authorization: headers
                .into_iter()
                .find(|(name, _)| name.eq_ignore_ascii_case("authorization"))
                .map(|(_, value)| value),
            body: bytes[header_end..header_end + length].to_vec(),
        })
    }

    pub(crate) async fn mock_server(
        handler: impl Fn(RecordedRequest, usize) -> Vec<Vec<u8>> + Send + Sync + 'static,
    ) -> (
        String,
        mpsc::UnboundedReceiver<RecordedRequest>,
        JoinHandle<()>,
    ) {
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let port = listener.local_addr().unwrap().port();
        let handler = Arc::new(handler);
        let (requests, receiver) = mpsc::unbounded_channel();
        let task = tokio::spawn(async move {
            let mut connection = 0usize;
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    return;
                };
                connection += 1;
                let handler = Arc::clone(&handler);
                let requests = requests.clone();
                tokio::spawn(async move {
                    let Some(request) = read_request(&mut stream).await else {
                        return;
                    };
                    let _ = requests.send(request.clone());
                    for chunk in handler(request, connection) {
                        if stream.write_all(&chunk).await.is_err() {
                            return;
                        }
                        tokio::task::yield_now().await;
                    }
                });
            }
        });
        (format!("http://127.0.0.1:{port}"), receiver, task)
    }

    fn sse_response(body: &str) -> Vec<u8> {
        let mut response = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
            body.len()
        )
        .into_bytes();
        response.extend_from_slice(body.as_bytes());
        response
    }

    pub(crate) fn chat_response(text: &str, input: u64, output: u64) -> Vec<u8> {
        let delta = serde_json::json!({"choices":[{"delta":{"content":text}}]});
        let last = serde_json::json!({
            "choices":[{"finish_reason":"stop"}],
            "usage":{"prompt_tokens":input,"completion_tokens":output}
        });
        sse_response(&format!(
            "data: {delta}\n\ndata: {last}\n\ndata: [DONE]\n\n"
        ))
    }

    struct HeldModel {
        base_url: String,
        requested: Arc<Notify>,
        disconnected: Arc<Notify>,
        server: JoinHandle<()>,
    }

    async fn held_model() -> HeldModel {
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let port = listener.local_addr().unwrap().port();
        let requested = Arc::new(Notify::new());
        let disconnected = Arc::new(Notify::new());
        let server = tokio::spawn({
            let requested = Arc::clone(&requested);
            let disconnected = Arc::clone(&disconnected);
            async move {
                let Ok((mut stream, _)) = listener.accept().await else {
                    return;
                };
                tokio::spawn(async move {
                    if read_request(&mut stream).await.is_none() {
                        return;
                    }
                    requested.notify_one();
                    let mut byte = [0u8; 1];
                    let _ = stream.read(&mut byte).await;
                    disconnected.notify_one();
                });
            }
        });
        HeldModel {
            base_url: format!("http://127.0.0.1:{port}"),
            requested,
            disconnected,
            server,
        }
    }

    struct DelayedUsageModel {
        base_url: String,
        requested: Arc<Notify>,
        send_usage: Arc<Notify>,
        server: JoinHandle<()>,
    }

    async fn delayed_usage_model() -> DelayedUsageModel {
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let port = listener.local_addr().unwrap().port();
        let requested = Arc::new(Notify::new());
        let send_usage = Arc::new(Notify::new());
        let server = tokio::spawn({
            let requested = Arc::clone(&requested);
            let send_usage = Arc::clone(&send_usage);
            async move {
                let Ok((mut stream, _)) = listener.accept().await else {
                    return;
                };
                tokio::spawn(async move {
                    if read_request(&mut stream).await.is_none() {
                        return;
                    }
                    let delta = serde_json::json!({"choices":[{"delta":{"content":"done \"finished\"\n"}}]});
                    let finish = serde_json::json!({"choices":[{"finish_reason":"stop"}]});
                    let usage = serde_json::json!({
                        "usage":{"prompt_tokens":23,"completion_tokens":5}
                    });
                    let first = format!("data: {delta}\n\ndata: {finish}\n\n");
                    let rest = format!("data: {usage}\n\ndata: [DONE]\n\n");
                    let header = format!(
                        "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                        first.len() + rest.len()
                    );
                    if stream.write_all(header.as_bytes()).await.is_err()
                        || stream.write_all(first.as_bytes()).await.is_err()
                    {
                        return;
                    }
                    requested.notify_one();
                    send_usage.notified().await;
                    let _ = stream.write_all(rest.as_bytes()).await;
                });
            }
        });
        DelayedUsageModel {
            base_url: format!("http://127.0.0.1:{port}"),
            requested,
            send_usage,
            server,
        }
    }

    pub(crate) fn test_engine(base_url: String) -> Engine {
        Engine::with_timeouts(
            EngineConfig {
                api: ApiKind::Chat,
                base_url,
                key: None,
                model: "test-model".into(),
                proxy: None,
                effort: None,
            },
            EngineTimeouts {
                connect: Duration::from_secs(20),
                first_byte: Duration::from_secs(20),
                idle: Duration::from_secs(20),
                retry_backoff: [
                    Duration::from_millis(1),
                    Duration::from_millis(2),
                    Duration::from_millis(3),
                ],
            },
        )
        .unwrap()
    }

    fn spawn_runner(factory: &Arc<PortFactory>, engine: Engine) -> TaskHandle {
        let connect_factory = Arc::clone(factory);
        spawn(
            1,
            "fill the form",
            TaskSettings::default(),
            engine,
            move || connect_port(Arc::clone(&connect_factory)),
        )
    }

    pub(crate) async fn wait_view(
        handle: &TaskHandle,
        mut matches: impl FnMut(&TaskView) -> bool,
    ) -> TaskView {
        let mut receiver = handle.view.clone();
        soon(async move {
            loop {
                let view = receiver.borrow().clone();
                if matches(&view) {
                    return view;
                }
                if receiver.changed().await.is_err() {
                    panic!("view channel closed");
                }
            }
        })
        .await
    }

    #[tokio::test]
    async fn switch_connects_then_releases_before_acquiring_and_ignores_the_old_port() {
        let (base, _, server) = mock_server(|_, index| {
            let reply = match index {
                1 => "move 100 100\nswitch Editor\nclick 0 0\n",
                2 => "move 100 100\n",
                _ => "done\n",
            };
            vec![chat_response(reply, 1, 1)]
        })
        .await;
        let apps = FakeApps::new();
        apps.add("edit", "Editor", AppStatus::Running);
        let factory = Arc::new(PortFactory::new(ScriptControls {
            lease: Some(7),
            release: Gate::new(true),
            ..ScriptControls::default()
        }));
        let targets = Targets {
            allowed: None,
            apps: Some(apps),
            connector: factory_connector(&factory),
        };
        let handle = spawn_task(
            1,
            "edit".into(),
            TaskSettings::default(),
            test_engine(base),
            Target::Desktop,
            targets,
        );
        let mut cursors = handle.cursor();
        factory.wait_connects(1).await;
        let old = factory.script(0);
        old.wait_actions(1).await;
        old.result(1, ActionResult::Ok);
        old.wait_releases(1).await;
        let new = factory.script(1);
        assert!(new.ops().is_empty());
        old.preempt();
        old.controls.release.open();
        new.wait_actions(1).await;
        assert_eq!(old.ops().last(), Some(&PortOp::ReleaseFinished));
        assert!(matches!(
            &new.ops()[..],
            [
                PortOp::AcquireStarted,
                PortOp::AcquireFinished,
                PortOp::FetchStarted { .. },
                PortOp::Act {
                    frame: 1,
                    command: 2,
                    ..
                }
            ]
        ));
        assert_eq!(soon(cursors.recv()).await.unwrap().target, Target::Desktop);
        assert!(
            matches!(soon(cursors.recv()).await.unwrap().target, Target::App { id, .. } if id == "edit")
        );
        old.emit(AgentPortEvent::Preempted {
            lease: 7,
            command: None,
            escape: false,
        });
        old.result(2, ActionResult::Unknown);
        old.close();
        new.result(2, ActionResult::Ok);
        soon(handle.wait()).await;
        assert_eq!(handle.view.borrow().state, TaskState::Done);
        server.abort();
    }

    #[tokio::test]
    async fn a_failed_connection_leaves_the_old_port_leased() {
        let (base, mut requests, server) = mock_server(|_, index| {
            vec![chat_response(
                if index == 1 {
                    "switch Editor\n"
                } else {
                    "key a\n"
                },
                1,
                1,
            )]
        })
        .await;
        let apps = FakeApps::new();
        apps.add("edit", "Editor", AppStatus::Running);
        let factory = Arc::new(PortFactory::new(ScriptControls::default()));
        let targets = Targets {
            allowed: None,
            apps: Some(apps),
            connector: Arc::new({
                let factory = factory.clone();
                move |target| {
                    if matches!(target, Target::App { .. }) {
                        return Arc::new(|| {
                            Box::pin(async { Err(AgentError::Connect("worker refused".into())) })
                        });
                    }
                    let factory = factory.clone();
                    Arc::new(move || Box::pin(connect_port(factory.clone())))
                }
            }),
        };
        let handle = spawn_task(
            1,
            "edit".into(),
            TaskSettings::default(),
            test_engine(base),
            Target::Desktop,
            targets,
        );
        factory.wait_connects(1).await;
        let old = factory.script(0);
        old.wait_actions(1).await;
        assert!(matches!(
            &old.ops()[..],
            [
                PortOp::AcquireStarted,
                PortOp::AcquireFinished,
                PortOp::FetchStarted { .. },
                PortOp::FetchStarted { .. },
                PortOp::Act { .. }
            ]
        ));
        let _ = requests.recv().await;
        assert!(requests
            .recv()
            .await
            .unwrap()
            .json()
            .to_string()
            .contains("worker refused"));
        assert_eq!(handle.view.borrow().target, Target::Desktop);
        handle.stop();
        soon(handle.wait()).await;
        server.abort();
    }

    #[tokio::test]
    async fn close_waits_for_port_replacement_and_honors_controls_and_generation_changes() {
        use super::super::{service::Applications, task::StepResult};
        for control in [Some(Control::Stop), Some(Control::Pause), None] {
            let (base, mut requests, server) = mock_server(|_, index| {
                let reply = if index == 1 {
                    "close Editor\n"
                } else {
                    "done\n"
                };
                vec![chat_response(reply, 1, 1)]
            })
            .await;
            let apps = FakeApps::new();
            apps.add("mail", "Mail", AppStatus::Running);
            apps.add("edit", "Editor", AppStatus::Running);
            let editor = Target::App {
                id: "edit".into(),
                name: "Editor".into(),
            };
            let mail = Target::App {
                id: "mail".into(),
                name: "Mail".into(),
            };
            let mut machine = TaskMachine::for_target(2, TaskSettings::default(), editor, true, 0);
            machine.cleanup.original = mail.clone();
            machine
                .cleanup
                .inherited
                .insert("edit".into(), apps.generation("edit").unwrap());
            let factory = Arc::new(PortFactory::new(ScriptControls {
                release: Gate::new(true),
                ..ScriptControls::default()
            }));
            let targets = Targets {
                allowed: None,
                apps: Some(apps.clone()),
                connector: factory_connector(&factory),
            };
            let handle = spawn_machine(
                machine,
                Input::Start {
                    text: "close it".into(),
                },
                test_engine(base),
                targets,
                None,
                None,
            );
            factory.wait_connects(2).await;
            let old = factory.script(0);
            old.wait_releases(1).await;
            assert_eq!(handle.view.borrow().target, mail);
            assert!(factory.script(1).ops().is_empty());
            assert_eq!(apps.runtime("edit").0, AppStatus::Running);
            if let Some(control) = control {
                handle.control.send(control).unwrap();
                let view = wait_view(&handle, |view| view.state != TaskState::Running).await;
                assert_eq!(view.steps[0].result, StepResult::Interrupted);
                old.controls.release.open();
                handle.stop();
            } else {
                // Another owner restarted Editor after the return was accepted.
                apps.set("edit", AppStatus::Running, Some(true));
                old.controls.release.open();
                let done = wait_view(&handle, |view| view.state == TaskState::Done).await;
                assert_eq!(done.target, mail);
                assert_eq!(done.steps.len(), 1);
                assert!(
                    matches!(&done.steps[0].result, StepResult::Rejected(e) if e.contains("restarted"))
                );
                requests.try_recv().unwrap();
                let text = requests.try_recv().unwrap().json().to_string();
                assert!(
                    text.contains("Now operating")
                        && text.contains("rejected: Application was stopped or restarted")
                );
                assert!(!text.contains("Your answer"));
            }
            soon(handle.wait()).await;
            assert_eq!(apps.runtime("edit").0, AppStatus::Running);
            assert!(requests.len() <= 1);
            server.abort();
        }
    }

    #[tokio::test]
    async fn list_cleanup_honors_takeover_stop_correction_and_restart_during_release() {
        use super::super::{service::Applications, task::StepResult};
        for action in ["takeover", "stop", "correction", "restart"] {
            let (base, mut requests, server) = mock_server(|_, index| {
                let reply = match index {
                    1 => "start Editor\n",
                    2 => "done \"saved\"\n",
                    3 => "close Editor\n",
                    _ => "ask \"Which file?\"\n",
                };
                vec![chat_response(reply, 1, 1)]
            })
            .await;
            let apps = FakeApps::new();
            apps.add("edit", "Editor", AppStatus::Stopped);
            apps.ready.notify_one();
            let factory = Arc::new(PortFactory::new(ScriptControls {
                release: Gate::new(true),
                ..ScriptControls::default()
            }));
            let handle = spawn_task(
                1,
                "Save the file".into(),
                TaskSettings::default(),
                test_engine(base),
                Target::None,
                Targets {
                    allowed: None,
                    apps: Some(apps.clone()),
                    connector: factory_connector(&factory),
                },
            );
            factory.wait_connects(1).await;
            let old = factory.script(0);
            old.wait_releases(1).await;
            assert_eq!(handle.view.borrow().target, Target::None);
            assert_eq!(apps.runtime("edit").0, AppStatus::Running);
            assert!(old.state.lock().unwrap().lease.is_some());
            assert_eq!(requests.len(), 3);
            match action {
                "takeover" => old.preempt(),
                "stop" => handle.stop(),
                "correction" => handle.say("Save another file"),
                "restart" => {
                    apps.set("edit", AppStatus::Running, Some(true));
                    old.close();
                    old.controls.release.open();
                }
                _ => unreachable!(),
            }
            let view = wait_view(&handle, |view| view.state != TaskState::Running).await;
            assert_eq!(view.target, Target::None);
            assert!(view.error.is_none());
            if action == "correction" {
                assert_eq!(view.reason, Some(PauseReason::Question));
                assert!(view.summary.is_none() && view.picture.is_none());
                assert_eq!(requests.len(), 4);
                for _ in 0..3 {
                    requests.try_recv().unwrap();
                }
                let last = requests.try_recv().unwrap().json().to_string();
                assert!(last.contains("The picture is blank."));
                assert!(last.contains("Save another file") && !last.contains("Your answer"));
            } else {
                assert_eq!(requests.len(), 3);
                assert_eq!(view.summary.as_deref(), Some("saved"));
                assert!(view.picture.is_some());
                if action == "takeover" {
                    assert_eq!(view.reason, Some(PauseReason::Takeover));
                } else {
                    assert_eq!(view.state, TaskState::Done);
                }
            }
            let close = view.steps.iter().find(|step| step.kind == "close").unwrap();
            if action == "restart" {
                assert!(
                    matches!(&close.result, StepResult::Rejected(e) if e.contains("restarted"))
                );
            } else {
                assert_eq!(close.result, StepResult::Interrupted);
                old.controls.release.open();
            }
            handle.stop();
            soon(handle.wait()).await;
            assert!(old.ops().contains(&PortOp::ReleaseFinished));
            assert_eq!(apps.runtime("edit").0, AppStatus::Running);
            assert_eq!(factory.connect_count(), 1);
            server.abort();
        }
    }

    #[tokio::test]
    async fn list_cleanup_closes_other_live_launches_without_another_connection() {
        use super::super::service::Applications;
        for restarted in [false, true] {
            let apps = FakeApps::new();
            apps.add("a", "Editor", AppStatus::Stopped);
            apps.add("b", "Chrome", AppStatus::Stopped);
            let source = apps.clone();
            let (base, mut requests, server) = mock_server(move |_, index| {
                let reply = match index {
                    1 => "start Editor\n",
                    2 => "look\n",
                    3 => "start Chrome\n",
                    4 => "done \"saved\"\n",
                    5 => {
                        if restarted {
                            source.set("a", AppStatus::Running, Some(true));
                        }
                        "close Chrome\n"
                    }
                    6 => "close Editor\n",
                    _ => "ask \"Unexpected request\"\n",
                };
                vec![chat_response(reply, 1, 1)]
            })
            .await;
            let controls = ScriptControls::default();
            let mut changed = picture(2);
            changed.scene.focused_window_title = Some("Document".into());
            controls
                .pictures
                .lock()
                .unwrap()
                .extend([picture(1), changed]);
            let factory = Arc::new(PortFactory::new(controls));
            let handle = spawn_task(
                1,
                "Read both".into(),
                TaskSettings::default(),
                test_engine(base),
                Target::None,
                Targets {
                    allowed: None,
                    apps: Some(apps.clone()),
                    connector: factory_connector(&factory),
                },
            );
            for _ in 0..2 {
                soon(apps.starting.notified()).await;
                apps.ready.notify_one();
            }
            soon(handle.wait()).await;
            let done = handle.view.borrow().clone();
            assert_eq!(done.state, TaskState::Done);
            assert_eq!(done.target, Target::None);
            assert_eq!(done.summary.as_deref(), Some("saved"));
            assert!(done.picture.is_some());
            assert_eq!(factory.connect_count(), 2);
            assert_eq!(apps.runtime("b").0, AppStatus::Stopped);
            assert_eq!(
                apps.runtime("a").0,
                if restarted {
                    AppStatus::Running
                } else {
                    AppStatus::Stopped
                }
            );
            let mut prompts = Vec::new();
            while let Ok(request) = requests.try_recv() {
                let json = request.json();
                let last = json["messages"].as_array().unwrap().last().unwrap();
                prompts.push(last["content"][0]["text"].as_str().unwrap().to_owned());
            }
            assert_eq!(prompts.len(), if restarted { 5 } else { 6 });
            assert!(prompts[4].contains(r#"Reply close "Chrome" now"#));
            assert!(!prompts[4].contains(r#"Reply close "Editor""#));
            if !restarted {
                let last = &prompts[5];
                assert!(last.contains("The picture is blank.") && !last.contains("[frame "));
                assert!(last.contains(r#"Reply close "Editor" now"#) && !last.contains("Chrome"));
                assert!(last.contains(r#"Your answer "saved" is kept"#));
            }
            server.abort();
        }
    }

    #[tokio::test]
    async fn takeover_during_launch_pauses_the_task_but_the_application_still_starts() {
        let (base, _, server) =
            mock_server(|_, _| vec![chat_response("start Editor\n", 1, 1)]).await;
        let apps = FakeApps::new();
        apps.add("edit", "Editor", AppStatus::Stopped);
        let factory = Arc::new(PortFactory::new(ScriptControls::default()));
        let targets = Targets {
            allowed: None,
            apps: Some(apps.clone()),
            connector: factory_connector(&factory),
        };
        let handle = spawn_task(
            1,
            "edit".into(),
            TaskSettings::default(),
            test_engine(base),
            Target::Desktop,
            targets,
        );
        soon(apps.starting.notified()).await;
        let old = factory.script(0);
        assert!(old.state.lock().unwrap().lease.is_some());
        old.preempt();
        wait_view(&handle, |view| view.reason == Some(PauseReason::Takeover)).await;
        old.wait_releases(1).await;
        handle.stop();
        soon(handle.wait()).await;
        apps.ready.notify_one();
        soon(apps.finished.notified()).await;
        assert_eq!(factory.scripts.lock().unwrap().len(), 1);
        server.abort();
    }

    #[tokio::test]
    async fn full_form_task_and_idle_runner_sends_nothing_more() {
        let request_count = Arc::new(AtomicUsize::new(0));
        let replies = [
            ("click 100 100 \"field\"\n", 11u64, 1u64),
            ("type \"hello\"\n", 12, 2),
            ("click 200 200 \"save\"\n", 13, 3),
            ("done \"submitted\"\n", 14, 4),
        ];
        let count_for_server = Arc::clone(&request_count);
        let (base, mut requests, server) = mock_server(move |_, _| {
            let index = count_for_server.fetch_add(1, Ordering::Relaxed);
            let (text, input, output) = replies.get(index).copied().unwrap_or(("look\n", 1, 1));
            vec![chat_response(text, input, output)]
        })
        .await;
        let factory = Arc::new(PortFactory::new(ScriptControls::default()));
        let handle = spawn_runner(&factory, test_engine(base));
        factory.wait_connects(1).await;
        let script = factory.script(0);

        for (index, kind) in ["click", "type", "click"].into_iter().enumerate() {
            script.wait_actions(index + 1).await;
            let actions = script.actions();
            assert!(matches!(
                actions[index],
                PortOp::Act {
                    command,
                    kind: actual,
                    ..
                } if command as usize == index + 1 && actual == kind
            ));
            script.result(index as u64 + 1, ActionResult::Ok);
            tokio::task::yield_now().await;
        }

        let view = wait_view(&handle, |view| view.state == TaskState::Done).await;
        assert_eq!(view.summary.as_deref(), Some("submitted"));
        soon(handle.wait()).await;
        let final_view = handle.view.borrow().clone();
        assert_eq!(final_view.usage.input, Some(50));
        assert_eq!(final_view.usage.output, Some(10));
        assert_eq!(script.state.lock().unwrap().lease, None);
        assert_eq!(request_count.load(Ordering::Relaxed), 4);
        assert_eq!(script.actions().len(), 3);
        for _ in 0..4 {
            let request = soon(requests.recv()).await.expect("missing model request");
            assert_eq!(request.method, "POST");
            assert_eq!(request.path, "/chat/completions");
            assert_eq!(request.json()["model"], "test-model");
        }
        for _ in 0..3 {
            tokio::task::yield_now().await;
        }
        assert!(requests.try_recv().is_err());
        assert_eq!(request_count.load(Ordering::Relaxed), 4);
        assert_eq!(script.actions().len(), 3);
        assert_eq!(*factory.connects.borrow(), 1);
        server.abort();
    }

    #[tokio::test]
    async fn takeover_during_model_call_aborts_the_http_request() {
        let model = held_model().await;
        let factory = Arc::new(PortFactory::new(ScriptControls::default()));
        let handle = spawn_runner(&factory, test_engine(model.base_url));
        factory.wait_connects(1).await;
        let script = factory.script(0);
        soon(model.requested.notified()).await;

        script.preempt();
        let view = wait_view(&handle, |view| {
            view.state == TaskState::Paused && view.reason == Some(PauseReason::Takeover)
        })
        .await;
        assert_eq!(view.reason, Some(PauseReason::Takeover));
        soon(model.disconnected.notified()).await;

        handle.stop();
        soon(handle.wait()).await;
        model.server.abort();
    }

    #[tokio::test]
    async fn closed_port_is_dropped_and_resume_connects_again() {
        let model = held_model().await;
        let factory = Arc::new(PortFactory::new(ScriptControls::default()));
        let handle = spawn_runner(&factory, test_engine(model.base_url));
        factory.wait_connects(1).await;
        let script = factory.script(0);
        soon(model.requested.notified()).await;

        script.close();
        wait_view(&handle, |view| {
            view.state == TaskState::Paused && view.reason == Some(PauseReason::Error)
        })
        .await;
        for _ in 0..3 {
            tokio::task::yield_now().await;
        }
        assert_eq!(*factory.connects.borrow(), 1);

        handle.resume();
        factory.wait_connects(2).await;
        assert_eq!(*factory.connects.borrow(), 2);
        assert!(!Arc::ptr_eq(&script, &factory.script(1)));

        handle.stop();
        soon(handle.wait()).await;
        model.server.abort();
    }

    #[tokio::test]
    async fn dropping_the_handle_while_an_action_is_held_releases_the_lease() {
        let (base, _requests, server) =
            mock_server(move |_, _| vec![chat_response("click 100 100 \"button\"\n", 3, 1)]).await;
        let factory = Arc::new(PortFactory::new(ScriptControls::default()));
        let handle = spawn_runner(&factory, test_engine(base));
        factory.wait_connects(1).await;
        let script = factory.script(0);
        script.wait_actions(1).await;

        drop(handle);
        script.wait_releases(1).await;
        server.abort();
    }

    #[tokio::test]
    async fn a_slow_fetch_does_not_delay_pause() {
        let model = held_model().await;
        let mut controls = ScriptControls::default();
        controls.fetch = Gate::new(true);
        let factory = Arc::new(PortFactory::new(controls));
        let handle = spawn_runner(&factory, test_engine(model.base_url));
        factory.wait_connects(1).await;
        let script = factory.script(0);
        script.wait_fetches(1).await;

        handle.pause();
        let view = wait_view(&handle, |view| {
            view.state == TaskState::Paused && view.reason == Some(PauseReason::User)
        })
        .await;
        assert_eq!(view.reason, Some(PauseReason::User));

        script.controls.fetch.open();
        handle.stop();
        soon(handle.wait()).await;
        model.server.abort();
    }

    #[tokio::test]
    async fn resume_discards_a_pending_fetch_before_using_the_new_settings() {
        let (base, mut requests, server) =
            mock_server(|_, _| vec![chat_response("done\n", 1, 1)]).await;
        let controls = ScriptControls {
            fetch: Gate::new(true),
            ..Default::default()
        };
        let factory = Arc::new(PortFactory::new(controls));
        let engine = test_engine(base);
        let handle = spawn_runner(&factory, engine.clone());
        factory.wait_connects(1).await;
        let script = factory.script(0);
        script.wait_fetches(1).await;
        handle.pause();
        let settings = TaskSettings {
            max_side: 900,
            ..Default::default()
        };
        handle.continue_with(None, None, Some((settings, engine)));
        script.wait_fetches(2).await;
        assert!(matches!(
            script.ops().last(),
            Some(PortOp::FetchStarted { max_side: 900, .. })
        ));
        assert_eq!(script.controls.fetch.held.receiver_count(), 1);
        script.controls.fetch.open();
        soon(handle.wait()).await;
        assert_eq!(handle.view.borrow().state, TaskState::Done);
        assert!(requests.try_recv().is_ok() && requests.try_recv().is_err());
        server.abort();
    }

    #[tokio::test]
    async fn quick_pause_resume_releases_before_acquiring_again() {
        let model = held_model().await;
        let mut controls = ScriptControls::default();
        controls.release = Gate::new(true);
        let factory = Arc::new(PortFactory::new(controls));
        let handle = spawn_runner(&factory, test_engine(model.base_url));
        factory.wait_connects(1).await;
        let script = factory.script(0);
        soon(model.requested.notified()).await;

        handle.pause();
        script.wait_releases(1).await;
        handle.resume();
        wait_view(&handle, |view| view.state == TaskState::Running).await;
        for _ in 0..3 {
            tokio::task::yield_now().await;
        }
        let acquires = script
            .ops()
            .iter()
            .filter(|op| matches!(op, PortOp::AcquireStarted))
            .count();
        assert_eq!(acquires, 1, "acquire started before the release finished");

        script.controls.release.open();
        script.wait_acquires(2).await;
        let ops = script.ops();
        let release_finished = ops
            .iter()
            .position(|op| matches!(op, PortOp::ReleaseFinished))
            .expect("release did not finish");
        let second_acquire = ops
            .iter()
            .enumerate()
            .filter(|(_, op)| matches!(op, PortOp::AcquireStarted))
            .nth(1)
            .map(|(index, _)| index)
            .expect("second acquire did not start");
        assert!(release_finished < second_acquire);

        handle.stop();
        soon(handle.wait()).await;
        model.server.abort();
    }

    #[tokio::test]
    async fn usage_of_the_last_round_arrives_after_done() {
        let model = delayed_usage_model().await;
        let factory = Arc::new(PortFactory::new(ScriptControls::default()));
        let handle = spawn_runner(&factory, test_engine(model.base_url));
        factory.wait_connects(1).await;
        soon(model.requested.notified()).await;

        let done = wait_view(&handle, |view| view.state == TaskState::Done).await;
        assert_eq!(done.usage.input, None);
        assert_eq!(done.usage.output, None);

        model.send_usage.notify_one();
        soon(handle.wait()).await;
        let view = handle.view.borrow().clone();
        assert_eq!(view.usage.input, Some(23));
        assert_eq!(view.usage.output, Some(5));
        model.server.abort();
    }

    #[tokio::test]
    async fn a_takeover_before_the_acquire_result_still_pauses() {
        let model = held_model().await;
        let mut controls = ScriptControls::default();
        controls.preempt_on_acquire = true;
        let factory = Arc::new(PortFactory::new(controls));
        let handle = spawn_runner(&factory, test_engine(model.base_url));
        let view = wait_view(&handle, |view| view.state == TaskState::Paused).await;
        assert_eq!(view.reason, Some(PauseReason::Takeover));
        factory.script(0).wait_releases(1).await;

        handle.stop();
        soon(handle.wait()).await;
        model.server.abort();
    }

    #[tokio::test]
    async fn a_click_where_the_preview_already_is_still_reaches_the_viewer() {
        // Two pieces: the first one already moves the preview to the target.
        let delta = |text: &str| serde_json::json!({"choices":[{"delta":{"content":text}}]});
        let body = format!(
            "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
            delta("click 100 100 "),
            delta("\"button\"\n")
        );
        let (base, _requests, server) = mock_server(move |_, _| vec![sse_response(&body)]).await;
        let factory = Arc::new(PortFactory::new(ScriptControls::default()));
        let handle = spawn_runner(&factory, test_engine(base));
        let mut cursor = handle.cursor();
        let mut previews = 0;
        let click = soon(async {
            loop {
                let update = cursor.recv().await.unwrap();
                if update.kind == CursorKind::Click {
                    return update;
                }
                previews += 1;
            }
        })
        .await;
        assert_eq!((click.x, click.y), (0.1, 0.1));
        assert_eq!(previews, 1);
        server.abort();
    }

    #[tokio::test]
    async fn a_paused_task_sends_nothing_to_port_or_model() {
        let (base, mut requests, server) =
            mock_server(|_, _| vec![chat_response("ask \"which one?\"\n", 3, 1)]).await;
        let factory = Arc::new(PortFactory::new(ScriptControls::default()));
        let handle = spawn_runner(&factory, test_engine(base));
        wait_view(&handle, |view| view.state == TaskState::Paused).await;
        let script = factory.script(0);
        script.wait_releases(1).await;
        soon(requests.recv()).await.unwrap();
        let before = script.ops().len();
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert_eq!(script.ops().len(), before);
        assert!(requests.try_recv().is_err());
        server.abort();
    }

    #[tokio::test]
    async fn picture_and_zoom_of_different_frames_are_fetched_once_more() {
        let region = NormalizedRect {
            x1: 0,
            y1: 0,
            x2: 500,
            y2: 500,
        };
        for (frames, fetches, expected) in [
            (vec![4, 4], 2, (4, 4)),
            (vec![4, 5, 6, 6], 4, (6, 6)),
            (vec![4, 5, 6, 7], 4, (6, 7)),
        ] {
            let controls = ScriptControls::default();
            *controls.pictures.lock().unwrap() = frames.into_iter().map(picture).collect();
            let script = Arc::new(ScriptedPort::new(controls));
            let port = Arc::new(AgentPort::Test(Arc::clone(&script) as _));
            let result = fetch_pair(port, 1280, Some(region)).await.unwrap();
            assert_eq!(script.ops().len(), fetches);
            assert_eq!((result.picture.frame, result.zoom.unwrap().frame), expected);
        }
    }

    #[tokio::test]
    async fn sharper_pixels_are_only_asked_for_while_the_desktop_shows_the_same() {
        use image::{ImageFormat, RgbImage};
        let desktop = |seed: u32, density: u32| {
            RgbImage::from_fn(400 * density, 400 * density, |x, y| {
                let cell = (x / density / 20 + y / density / 20 * 20 + seed) * 7919;
                image::Rgb([(cell % 251) as u8, (cell % 241) as u8, (cell % 239) as u8])
            })
        };
        let shown = |image: RgbImage, format| {
            let (image_width, image_height) = image.dimensions();
            let mut bytes = std::io::Cursor::new(Vec::new());
            image.write_to(&mut bytes, format).unwrap();
            crate::compositor::observer::Picture {
                jpeg: bytes.into_inner().into(),
                width: 400,
                height: 400,
                image_width,
                image_height,
                ..picture(1)
            }
        };
        let half = image::imageops::thumbnail(&desktop(0, 1), 200, 200);
        let sent = shown(half, ImageFormat::Jpeg);
        let png = |seed, density| shown(desktop(seed, density), ImageFormat::Png);
        let whole = super::super::protocol::WHOLE;
        for (pictures, sharp, fetches, width) in [
            (vec![png(0, 1), png(0, 2)], true, 2, 800),
            (vec![png(0, 1), png(5, 2)], true, 2, 400),
            (vec![png(5, 1), png(0, 2)], true, 1, 200),
            (vec![png(0, 1), png(0, 2)], false, 1, 400),
        ] {
            let controls = ScriptControls::default();
            *controls.pictures.lock().unwrap() = pictures.into();
            let script = Arc::new(ScriptedPort::new(controls));
            let port = Arc::new(AgentPort::Test(Arc::clone(&script) as _));
            let kept = keep_picture(Some(port), sent.clone(), whole, sharp).await;
            assert_eq!(script.ops().len(), fetches);
            assert_eq!(kept.unwrap().width, width);
        }
        let kept = keep_picture(None, sent, whole, true).await;
        assert_eq!(kept.unwrap().width, 200);
    }
}
