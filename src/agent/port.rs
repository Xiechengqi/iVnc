use super::protocol::Exact;
use crate::compositor::{
    agent_seat::{ActionResult, AgentAction, LeaseEndReason},
    observer::{NormalizedRect, ObserverUpdate, Picture},
};
use std::{
    collections::VecDeque,
    fmt,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::Notify;

#[cfg(not(test))]
pub const RENEW_INTERVAL: Duration = Duration::from_secs(2);
#[cfg(test)]
pub const RENEW_INTERVAL: Duration = Duration::from_millis(20);
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AgentError {
    NoLease,
    LeaseEnded,
    Timeout,
    ConnectionLost,
    PortClosed,
    Connect(String),
    Server(String),
    Protocol(String),
}

impl fmt::Display for AgentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoLease => write!(f, "no lease is held"),
            Self::LeaseEnded => write!(f, "the lease has ended"),
            Self::Timeout => write!(f, "the request timed out"),
            Self::ConnectionLost => write!(f, "the connection was lost"),
            Self::PortClosed => write!(f, "the agent port is closed"),
            Self::Connect(message) => write!(f, "connection failed: {message}"),
            Self::Server(message) => write!(f, "the desktop refused the request: {message}"),
            Self::Protocol(message) => write!(f, "invalid agent protocol: {message}"),
        }
    }
}

impl std::error::Error for AgentError {}

#[cfg(test)]
pub trait TestPortBackend: Send + Sync + 'static {
    fn acquire<'a>(
        &'a self,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<AcquireOutcome, AgentError>> + Send + 'a>,
    >;
    fn renew<'a>(
        &'a self,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), AgentError>> + Send + 'a>>;
    fn release<'a>(
        &'a self,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), AgentError>> + Send + 'a>>;
    fn act<'a>(
        &'a self,
        command: u64,
        frame: u64,
        focus: Option<uuid::Uuid>,
        action: AgentAction,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), AgentError>> + Send + 'a>>;
    fn fetch<'a>(
        &'a self,
        max_side: u32,
        region: Option<NormalizedRect>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Picture, AgentError>> + Send + 'a>>;
    fn fetch_exact<'a>(
        &'a self,
        max_side: u32,
        _exact: Exact,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Picture, AgentError>> + Send + 'a>>
    {
        self.fetch(max_side, Some(super::protocol::WHOLE))
    }
}

pub enum AcquireOutcome {
    Acquired(AgentLease),
    Busy,
}

#[derive(Clone, Debug, PartialEq)]
pub enum AgentPortEvent {
    Changed(ObserverUpdate),
    Result {
        command: u64,
        result: ActionResult,
    },
    /// The end of a lease names it: the event may arrive after the next lease
    /// has been acquired.
    Preempted {
        lease: u64,
        command: Option<u64>,
        escape: bool,
    },
    StopRequested,
    LeaseEnded {
        lease: u64,
        reason: LeaseEndReason,
    },
    Cursor {
        x: u32,
        y: u32,
    },
    Closed,
}

#[derive(Default)]
struct EventQueue {
    events: VecDeque<AgentPortEvent>,
    closed: bool,
}

pub(crate) struct EventHub {
    queue: Mutex<EventQueue>,
    notify: Notify,
}

impl Default for EventHub {
    fn default() -> Self {
        Self {
            queue: Mutex::new(EventQueue::default()),
            notify: Notify::new(),
        }
    }
}

impl EventHub {
    pub fn emit(&self, event: AgentPortEvent) {
        let mut queue = self.queue.lock().unwrap();
        if queue.closed {
            return;
        }
        if matches!(event, AgentPortEvent::Changed(_)) {
            if let Some(index) = queue
                .events
                .iter()
                .position(|queued| matches!(queued, AgentPortEvent::Changed(_)))
            {
                queue.events.remove(index);
            }
        }
        queue.events.push_back(event);
        drop(queue);
        self.notify.notify_one();
    }

    pub fn close(&self) {
        let mut queue = self.queue.lock().unwrap();
        queue.closed = true;
        drop(queue);
        self.notify.notify_one();
    }

    async fn recv(&self) -> Option<AgentPortEvent> {
        loop {
            {
                let mut queue = self.queue.lock().unwrap();
                if let Some(event) = queue.events.pop_front() {
                    return Some(event);
                }
                if queue.closed {
                    return None;
                }
            }
            self.notify.notified().await;
        }
    }
}

pub struct AgentEvents {
    pub(crate) hub: Arc<EventHub>,
}

impl AgentEvents {
    pub async fn recv(&mut self) -> Option<AgentPortEvent> {
        self.hub.recv().await
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LeaseLifetimeState {
    Active,
    Dropped,
    Finished,
}

pub(crate) struct LeaseLifetime {
    state: Mutex<LeaseLifetimeState>,
    notify: Notify,
}

impl LeaseLifetime {
    fn new() -> Self {
        Self {
            state: Mutex::new(LeaseLifetimeState::Active),
            notify: Notify::new(),
        }
    }

    pub fn finish(&self) {
        let mut state = self.state.lock().unwrap();
        if *state != LeaseLifetimeState::Finished {
            *state = LeaseLifetimeState::Finished;
            drop(state);
            self.notify.notify_one();
        }
    }

    fn dropped(&self) {
        let mut state = self.state.lock().unwrap();
        if *state == LeaseLifetimeState::Active {
            *state = LeaseLifetimeState::Dropped;
            drop(state);
            self.notify.notify_one();
        }
    }

    pub fn drop_requested(&self) -> bool {
        *self.state.lock().unwrap() == LeaseLifetimeState::Dropped
    }

    pub fn active(&self) -> bool {
        *self.state.lock().unwrap() == LeaseLifetimeState::Active
    }

    pub async fn notified(&self) {
        self.notify.notified().await;
    }
}

pub struct AgentLease {
    id: u64,
    lifetime: Arc<LeaseLifetime>,
}

impl AgentLease {
    pub(crate) fn new(id: u64) -> Self {
        Self {
            id,
            lifetime: Arc::new(LeaseLifetime::new()),
        }
    }

    pub fn id(&self) -> u64 {
        self.id
    }

    pub(crate) fn lifetime(&self) -> Arc<LeaseLifetime> {
        Arc::clone(&self.lifetime)
    }
}

impl Drop for AgentLease {
    fn drop(&mut self) {
        self.lifetime.dropped();
    }
}

pub enum AgentPort {
    #[cfg(test)]
    Test(Arc<dyn TestPortBackend>),
    Local(crate::agent::local::LocalPort),
    Worker(crate::agent::worker::WorkerPort),
}

impl AgentPort {
    pub fn local(
        agent_sender: tokio::sync::mpsc::UnboundedSender<
            crate::compositor::agent_seat::AgentRequest,
        >,
        observer: Arc<crate::compositor::observer::Observer>,
    ) -> (Self, AgentEvents) {
        let (port, events) = crate::agent::local::LocalPort::new(agent_sender, observer);
        (Self::Local(port), events)
    }

    pub async fn worker(id: &str) -> Result<(Self, AgentEvents), AgentError> {
        let (port, events) = crate::agent::worker::connect(id).await?;
        Ok((Self::Worker(port), events))
    }

    pub async fn acquire(&self) -> Result<AcquireOutcome, AgentError> {
        match self {
            #[cfg(test)]
            Self::Test(port) => port.acquire().await,
            Self::Local(port) => port.acquire().await,
            Self::Worker(port) => port.acquire().await,
        }
    }

    pub async fn renew(&self) -> Result<(), AgentError> {
        match self {
            #[cfg(test)]
            Self::Test(port) => port.renew().await,
            Self::Local(port) => port.renew().await,
            Self::Worker(port) => port.renew().await,
        }
    }

    pub async fn release(&self) -> Result<(), AgentError> {
        match self {
            #[cfg(test)]
            Self::Test(port) => port.release().await,
            Self::Local(port) => port.release().await,
            Self::Worker(port) => port.release().await,
        }
    }

    pub async fn act(
        &self,
        command: u64,
        frame: u64,
        focus: Option<uuid::Uuid>,
        action: AgentAction,
    ) -> Result<(), AgentError> {
        match self {
            #[cfg(test)]
            Self::Test(port) => port.act(command, frame, focus, action).await,
            Self::Local(port) => port.act(command, frame, focus, action).await,
            Self::Worker(port) => port.act(command, frame, focus, action).await,
        }
    }

    pub async fn fetch(
        &self,
        max_side: u32,
        region: Option<NormalizedRect>,
    ) -> Result<Picture, AgentError> {
        match self {
            #[cfg(test)]
            Self::Test(port) => port.fetch(max_side, region).await,
            Self::Local(port) => port.fetch(max_side, region).await,
            Self::Worker(port) => port.fetch(max_side, region).await,
        }
    }

    /// Lossless pixels of one region as a PNG. An older worker sends the whole
    /// desktop as a JPEG of `max_side` instead.
    pub async fn fetch_exact(&self, max_side: u32, exact: Exact) -> Result<Picture, AgentError> {
        match self {
            #[cfg(test)]
            Self::Test(port) => port.fetch_exact(max_side, exact).await,
            Self::Local(port) => port.fetch_exact(exact).await,
            Self::Worker(port) => port.fetch_exact(max_side, exact).await,
        }
    }
}

pub(crate) fn cursor_position(action: &AgentAction) -> Option<(u32, u32)> {
    match action {
        AgentAction::Move { x, y } | AgentAction::Click { x, y, .. } => Some((*x, *y)),
        AgentAction::Drag { from, .. } => Some(*from),
        AgentAction::Scroll { x, y, .. } => Some((*x, *y)),
        AgentAction::ReadAll { .. }
        | AgentAction::Open { .. }
        | AgentAction::SubmitAddress
        | AgentAction::Key { .. }
        | AgentAction::ReplaceTab
        | AgentAction::Type { .. } => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compositor::{agent_seat::AutomaticRead, observer::SceneState};
    use std::time::Instant;

    #[test]
    fn older_click_messages_keep_the_strict_check() {
        let json = r#"{"Click":{"x":10,"y":11,"button":0,"count":1,"modifiers":[]}}"#;
        assert!(matches!(
            serde_json::from_str::<AgentAction>(json).unwrap(),
            AgentAction::Click {
                allow_line_change: false,
                confirmed_window: None,
                ..
            }
        ));
    }

    #[test]
    fn action_and_result_serde_round_trips() {
        let actions = vec![
            AgentAction::Move { x: 1, y: 2 },
            AgentAction::Click {
                x: 3,
                y: 4,
                button: 2,
                count: 2,
                modifiers: vec![0xffe3, 0xffe1],
                allow_line_change: false,
                confirmed_window: None,
            },
            AgentAction::Drag {
                from: (5, 6),
                to: (7, 8),
            },
            AgentAction::Scroll {
                x: 9,
                y: 10,
                dx: -20,
                dy: 30,
            },
            AgentAction::Key {
                keysyms: vec![0xff0d],
            },
            AgentAction::ReadAll {
                part: 2,
                automatic: None,
            },
            AgentAction::ReadAll {
                part: 1,
                automatic: Some(AutomaticRead {
                    window: (&SceneState::default()).into(),
                    close_find: true,
                }),
            },
            AgentAction::ReplaceTab,
            AgentAction::SubmitAddress,
            AgentAction::Open {
                address: "https://example.org/".into(),
                target: crate::compositor::agent_seat::OpenTarget::WebApp,
                window: (&SceneState::default()).into(),
            },
            AgentAction::Type {
                text: "secret text".into(),
            },
        ];
        for action in actions {
            let json = serde_json::to_string(&action).unwrap();
            assert_eq!(serde_json::from_str::<AgentAction>(&json).unwrap(), action);
        }

        let results = vec![
            ActionResult::Ok,
            ActionResult::Opened(uuid::Uuid::new_v4()),
            ActionResult::Rejected("invalid_button".into()),
            ActionResult::Stale,
            ActionResult::Preempted { partial: true },
            ActionResult::Unknown,
        ];
        for result in results {
            let json = serde_json::to_string(&result).unwrap();
            assert_eq!(serde_json::from_str::<ActionResult>(&json).unwrap(), result);
        }
    }

    #[tokio::test]
    async fn queued_changes_are_latest_wins_without_dropping_other_events() {
        let hub = Arc::new(EventHub::default());
        let mut events = AgentEvents {
            hub: Arc::clone(&hub),
        };
        let update = |frame| ObserverUpdate {
            frame,
            width: 10,
            height: 10,
            scene: SceneState::default(),
            last_change_at: Some(Instant::now()),
            last_click_reaction_at: None,
            last_click_effect_at: None,
            last_change_small: false,
            last_change_share: 0.5,
            changed_since_fetch: None,
        };
        hub.emit(AgentPortEvent::Changed(update(1)));
        hub.emit(AgentPortEvent::Result {
            command: 7,
            result: ActionResult::Ok,
        });
        hub.emit(AgentPortEvent::Changed(update(2)));

        assert!(matches!(
            events.recv().await,
            Some(AgentPortEvent::Result {
                command: 7,
                result: ActionResult::Ok
            })
        ));
        match events.recv().await {
            Some(AgentPortEvent::Changed(update)) => assert_eq!(update.frame, 2),
            other => panic!("expected newest change, got {other:?}"),
        }
    }
}
