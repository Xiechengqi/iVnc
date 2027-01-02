use super::port::{
    cursor_position, AcquireOutcome, AgentError, AgentEvents, AgentLease, AgentPortEvent, EventHub,
    LeaseLifetime, RENEW_INTERVAL, REQUEST_TIMEOUT,
};
use super::protocol::Exact;
use crate::compositor::{
    agent_seat::{ActionResult, AgentAction, AgentEvent, AgentRequest, LeaseEndReason},
    observer::{NormalizedRect, Observer, ObserverGuard, Picture},
    sharp::SharpRequest,
};
use std::{
    collections::BTreeSet,
    sync::{Arc, Mutex, Weak},
};
use tokio::{
    sync::{mpsc, oneshot},
    task::JoinHandle,
};

struct LeaseRecord {
    id: u64,
    lifetime: Arc<LeaseLifetime>,
    pending: BTreeSet<u64>,
    ending: bool,
    renewal: JoinHandle<()>,
    forward: Mutex<Option<JoinHandle<()>>>,
    _observer: ObserverGuard,
}

#[derive(Default)]
struct LocalState {
    lease: Option<LeaseRecord>,
    acquiring: bool,
}

struct LocalInner {
    seat: mpsc::UnboundedSender<AgentRequest>,
    observer: Arc<Observer>,
    renewal: Option<std::time::Duration>,
    hub: Arc<EventHub>,
    state: Mutex<LocalState>,
    observer_task: Mutex<Option<JoinHandle<()>>>,
}

pub struct LocalPort {
    inner: Arc<LocalInner>,
}

impl LocalPort {
    pub fn new(
        seat: mpsc::UnboundedSender<AgentRequest>,
        observer: Arc<Observer>,
    ) -> (Self, AgentEvents) {
        Self::with_renewal(seat, observer, Some(RENEW_INTERVAL))
    }

    pub(crate) fn new_passive(
        seat: mpsc::UnboundedSender<AgentRequest>,
        observer: Arc<Observer>,
    ) -> (Self, AgentEvents) {
        Self::with_renewal(seat, observer, None)
    }

    fn with_renewal(
        seat: mpsc::UnboundedSender<AgentRequest>,
        observer: Arc<Observer>,
        renewal: Option<std::time::Duration>,
    ) -> (Self, AgentEvents) {
        let hub = Arc::new(EventHub::default());
        let inner = Arc::new(LocalInner {
            seat,
            observer,
            renewal,
            hub: Arc::clone(&hub),
            state: Mutex::new(LocalState::default()),
            observer_task: Mutex::new(None),
        });
        let task = tokio::spawn(forward_observer(
            Arc::clone(&inner.observer),
            Arc::downgrade(&hub),
        ));
        *inner.observer_task.lock().unwrap() = Some(task);
        (Self { inner }, AgentEvents { hub })
    }

    pub async fn acquire(&self) -> Result<AcquireOutcome, AgentError> {
        {
            let mut state = self.inner.state.lock().unwrap();
            if state.lease.is_some() || state.acquiring {
                return Ok(AcquireOutcome::Busy);
            }
            state.acquiring = true;
        }
        let mut guard = AcquiringGuard::new(Arc::downgrade(&self.inner));
        let result = self.acquire_inner().await;
        if matches!(result, Err(_) | Ok(AcquireOutcome::Busy)) {
            self.inner.state.lock().unwrap().acquiring = false;
        }
        guard.disarm();
        result
    }

    async fn acquire_inner(&self) -> Result<AcquireOutcome, AgentError> {
        let (events, mut receiver) = mpsc::unbounded_channel();
        self.inner
            .seat
            .send(AgentRequest::Acquire { events })
            .map_err(|_| AgentError::PortClosed)?;
        let first = tokio::time::timeout(REQUEST_TIMEOUT, receiver.recv())
            .await
            .map_err(|_| AgentError::Timeout)?
            .ok_or(AgentError::PortClosed)?;
        let lease_id = match first {
            AgentEvent::Busy => return Ok(AcquireOutcome::Busy),
            AgentEvent::Acquired { lease } => lease,
            _ => return Err(AgentError::Protocol("unexpected acquire answer".into())),
        };

        let lease = AgentLease::new(lease_id);
        let lifetime = lease.lifetime();
        let renewal = spawn_renewal(
            Arc::downgrade(&self.inner),
            lease_id,
            Arc::clone(&lifetime),
            self.inner.renewal,
        );
        let record = LeaseRecord {
            id: lease_id,
            lifetime,
            pending: BTreeSet::new(),
            ending: false,
            renewal,
            forward: Mutex::new(None),
            _observer: self.inner.observer.observe(),
        };
        {
            let mut state = self.inner.state.lock().unwrap();
            state.lease = Some(record);
            state.acquiring = false;
        }
        let forward = tokio::spawn(forward_seat_events(
            Arc::clone(&self.inner),
            lease_id,
            receiver,
        ));
        let mut state = self.inner.state.lock().unwrap();
        if let Some(record) = state.lease.as_mut().filter(|record| record.id == lease_id) {
            *record.forward.lock().unwrap() = Some(forward);
        }
        drop(state);
        Ok(AcquireOutcome::Acquired(lease))
    }

    pub async fn renew(&self) -> Result<(), AgentError> {
        let lease = self.live_lease()?;
        self.inner
            .seat
            .send(AgentRequest::Renew { lease })
            .map_err(|_| AgentError::PortClosed)
    }

    pub async fn release(&self) -> Result<(), AgentError> {
        let (lease, lifetime) = {
            let mut state = self.inner.state.lock().unwrap();
            let record = state.lease.as_mut().ok_or(AgentError::NoLease)?;
            if record.ending {
                return Err(AgentError::LeaseEnded);
            }
            record.ending = true;
            (record.id, Arc::clone(&record.lifetime))
        };
        lifetime.finish();
        self.inner
            .seat
            .send(AgentRequest::Release { lease })
            .map_err(|_| AgentError::PortClosed)
    }

    pub async fn act(
        &self,
        command: u64,
        frame: u64,
        focus: Option<uuid::Uuid>,
        action: AgentAction,
    ) -> Result<(), AgentError> {
        let lease = {
            let mut state = self.inner.state.lock().unwrap();
            let record = state
                .lease
                .as_mut()
                .filter(|record| !record.ending)
                .ok_or(AgentError::NoLease)?;
            if !record.pending.insert(command) {
                return Err(AgentError::Protocol("duplicate command".into()));
            }
            record.id
        };
        let request = AgentRequest::Act {
            lease,
            command,
            frame,
            focus,
            action: action.clone(),
        };
        if self.inner.seat.send(request).is_err() {
            forget_pending(&self.inner, lease, command);
            return Err(AgentError::PortClosed);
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
        self.live_lease()?;
        let observer = Arc::clone(&self.inner.observer);
        tokio::time::timeout(REQUEST_TIMEOUT, async move {
            let mut updates = observer.subscribe();
            loop {
                if updates.borrow().frame != 0 {
                    break;
                }
                if updates.changed().await.is_err() {
                    return Err(AgentError::PortClosed);
                }
            }
            let guard = observer.observe();
            let blocking_observer = Arc::clone(&observer);
            tokio::task::spawn_blocking(move || {
                let _guard = guard;
                blocking_observer.fetch(max_side, region)
            })
            .await
            .map_err(|_| AgentError::PortClosed)?
            .map_err(AgentError::Server)
        })
        .await
        .map_err(|_| AgentError::Timeout)?
    }

    pub async fn fetch_exact(&self, exact: Exact) -> Result<Picture, AgentError> {
        let lease = self.live_lease()?;
        let sharp = match exact.sharp {
            Some(frame) => {
                let (reply, picture) = oneshot::channel();
                let request = SharpRequest {
                    frame,
                    region: exact.region,
                    reply,
                };
                self.inner
                    .seat
                    .send(AgentRequest::Sharp { lease, request })
                    .map_err(|_| AgentError::PortClosed)?;
                let picture = tokio::time::timeout(REQUEST_TIMEOUT, picture)
                    .await
                    .map_err(|_| AgentError::Timeout)?
                    .map_err(|_| AgentError::Server("no sharp picture".into()))?;
                Some(picture)
            }
            None => None,
        };
        let observer = Arc::clone(&self.inner.observer);
        tokio::task::spawn_blocking(move || observer.exact(exact.region, sharp.as_deref()))
            .await
            .map_err(|_| AgentError::PortClosed)?
            .map_err(AgentError::Server)
    }

    fn live_lease(&self) -> Result<u64, AgentError> {
        let state = self.inner.state.lock().unwrap();
        state
            .lease
            .as_ref()
            .filter(|record| !record.ending && record.lifetime.active())
            .map(|record| record.id)
            .ok_or(AgentError::NoLease)
    }
}

impl Drop for LocalPort {
    fn drop(&mut self) {
        let record = self.inner.state.lock().unwrap().lease.take();
        if let Some(record) = record {
            record.lifetime.finish();
            record.renewal.abort();
            if let Some(forward) = record.forward.lock().unwrap().take() {
                forward.abort();
            }
        }
        if let Some(task) = self.inner.observer_task.lock().unwrap().take() {
            task.abort();
        }
        self.inner.hub.emit(AgentPortEvent::Closed);
        self.inner.hub.close();
    }
}

struct AcquiringGuard {
    inner: Weak<LocalInner>,
    active: bool,
}

impl AcquiringGuard {
    fn new(inner: Weak<LocalInner>) -> Self {
        Self {
            inner,
            active: true,
        }
    }

    fn disarm(&mut self) {
        self.active = false;
    }
}

impl Drop for AcquiringGuard {
    fn drop(&mut self) {
        if self.active {
            if let Some(inner) = self.inner.upgrade() {
                inner.state.lock().unwrap().acquiring = false;
            }
        }
    }
}

fn spawn_renewal(
    inner: Weak<LocalInner>,
    lease: u64,
    lifetime: Arc<LeaseLifetime>,
    renewal: Option<std::time::Duration>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let Some(period) = renewal else {
            lifetime.notified().await;
            if lifetime.drop_requested() {
                if let Some(inner) = inner.upgrade() {
                    mark_ending(&inner, lease);
                    let _ = inner.seat.send(AgentRequest::Release { lease });
                }
            }
            return;
        };
        let mut interval = tokio::time::interval(period);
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
                    if inner.seat.send(AgentRequest::Renew { lease }).is_err() {
                        break;
                    }
                }
                _ = lifetime_notice => {
                    if lifetime.drop_requested() {
                        if let Some(inner) = inner.upgrade() {
                            mark_ending(&inner, lease);
                            let _ = inner.seat.send(AgentRequest::Release { lease });
                        }
                    }
                    break;
                }
            }
        }
    })
}

fn mark_ending(inner: &Arc<LocalInner>, lease: u64) {
    let mut state = inner.state.lock().unwrap();
    if let Some(record) = state.lease.as_mut().filter(|record| record.id == lease) {
        record.ending = true;
    }
}

fn forget_pending(inner: &Arc<LocalInner>, lease: u64, command: u64) {
    let mut state = inner.state.lock().unwrap();
    if let Some(record) = state.lease.as_mut().filter(|record| record.id == lease) {
        record.pending.remove(&command);
    }
}

fn end_lease(inner: &Arc<LocalInner>, lease: u64) -> bool {
    let record = {
        let mut state = inner.state.lock().unwrap();
        if state
            .lease
            .as_ref()
            .is_some_and(|record| record.id == lease)
        {
            state.lease.take()
        } else {
            None
        }
    };
    let Some(mut record) = record else {
        return false;
    };
    record.lifetime.finish();
    record.renewal.abort();
    for command in std::mem::take(&mut record.pending) {
        inner.hub.emit(AgentPortEvent::Result {
            command,
            result: ActionResult::Rejected("lease_ended".into()),
        });
    }
    true
}

async fn forward_seat_events(
    inner: Arc<LocalInner>,
    lease: u64,
    mut receiver: mpsc::UnboundedReceiver<AgentEvent>,
) {
    while let Some(event) = receiver.recv().await {
        match event {
            AgentEvent::Result { command, result } => {
                forget_pending(&inner, lease, command);
                inner.hub.emit(AgentPortEvent::Result { command, result });
            }
            AgentEvent::Preempted { command, escape } => {
                end_lease(&inner, lease);
                inner.hub.emit(AgentPortEvent::Preempted {
                    lease,
                    command,
                    escape,
                });
            }
            AgentEvent::StopRequested => {
                inner.hub.emit(AgentPortEvent::StopRequested);
            }
            AgentEvent::LeaseEnded { reason } => {
                end_lease(&inner, lease);
                inner.hub.emit(AgentPortEvent::LeaseEnded { lease, reason });
            }
            AgentEvent::Acquired { .. } | AgentEvent::Busy | AgentEvent::Renewed { .. } => {}
        }
    }
    if end_lease(&inner, lease) {
        inner.hub.emit(AgentPortEvent::LeaseEnded {
            lease,
            reason: LeaseEndReason::Closed,
        });
    }
}

async fn forward_observer(observer: Arc<Observer>, hub: Weak<EventHub>) {
    let mut updates = observer.subscribe();
    let mut last_emitted = None;
    loop {
        let update = updates.borrow().clone();
        if update.frame != 0 && last_emitted.as_ref() != Some(&update) {
            let Some(hub) = hub.upgrade() else {
                break;
            };
            hub.emit(AgentPortEvent::Changed(update.clone()));
            last_emitted = Some(update);
        }
        if updates.changed().await.is_err() {
            break;
        }
    }
}
