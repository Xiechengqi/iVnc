//! Agent input arbitration on the compositor thread.
//!
//! The seat owns no event sources and never waits. Every timed action step is
//! examined only when the main loop calls `service` with the current time.
use super::observer::{Observer, ObserverGuard, SceneState, Staleness, TextFocus};
use super::sharp::SharpRequest;
use super::text_input::BarSelection;
use crate::input::{human::HumanInput, keysym::keysym_to_keycode, InputEvent, InputEventData};
use crate::{agent::page::PageText, clipboard::paste::Shortcut};
use std::{
    collections::{BTreeMap, VecDeque},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    task::Poll,
    time::{Duration, Instant},
};
use tokio::sync::mpsc;
use xkbcommon::xkb::keysyms::{KEY_Delete, KEY_Return, KEY_l as LOWER_L};

pub const LEASE_TIMEOUT: Duration = Duration::from_secs(6);
pub const AGENT_PASTE_TIMEOUT: Duration = Duration::from_secs(2);
const YIELD_QUIET: Duration = Duration::from_millis(800);
const ESCAPE_WINDOW: Duration = Duration::from_millis(600);
const STEP_GAP: Duration = Duration::from_millis(4);
const KEY_GAP: Duration = Duration::from_millis(2);
const CLICK_HOLD: Duration = Duration::from_millis(28);
const CLICK_REPEAT: Duration = Duration::from_millis(58);
const DRAG_DURATION: Duration = Duration::from_millis(300);
const DRAG_STEPS: usize = 20;
const SCROLL_STEP_INTERVAL: Duration = Duration::from_millis(16);
const SCROLL_STEP_PIXELS: i32 = 120;
const TYPE_STEP_INTERVAL: Duration = Duration::from_millis(12);
const TYPE_KEY_LIMIT: usize = 200;
const BAR_TIMEOUT: Duration = Duration::from_secs(2);
const BAR_POLL: Duration = Duration::from_millis(20);
const SHIFT_L: u32 = 0xffe1;
const CTRL_L: u32 = 0xffe3;
const ESCAPE: u32 = 0xff1b;
const KEY_T: u32 = 0x74;
const KEY_W: u32 = 0x77;
const PAGE_UP: u32 = 0xff55;

pub trait AgentInjector {
    fn desktop_size(&self) -> (u32, u32);
    fn motion(&mut self, x: f64, y: f64, now: Instant);
    fn button(&mut self, button: u8, pressed: bool, now: Instant);
    fn scroll(&mut self, dx: f64, dy: f64, now: Instant);
    fn key(&mut self, keysym: u32, pressed: bool, now: Instant);
    fn commit_text(&mut self, text: &str) -> bool;
    fn read_page(
        &mut self,
        part: u32,
        find: Option<TextFocus>,
        now: Instant,
    ) -> Poll<Option<PageText>>;
    fn cancel_read_page(&mut self);
    fn begin_paste(
        &mut self,
        text: Arc<[u8]>,
        shortcut: Shortcut,
        now: Instant,
    ) -> Result<AgentPasteHandle, &'static str>;
    /// Whether Caps Lock would swap the case of typed letters.
    fn caps_lock(&self) -> bool;
    fn scene(&self) -> SceneState;
    fn focused_app_id(&self) -> Option<String>;
    fn same_client(&self, window: uuid::Uuid) -> bool;
    fn address_bar(&self) -> Option<BarSelection>;
    fn render_staleness(
        &mut self,
        frame: u64,
        x: u32,
        y: u32,
        allow_line_change: bool,
        now: Instant,
    ) -> Staleness;
    fn start_sharp(&mut self, request: SharpRequest, now: Instant);
    fn sharp_active(&self) -> bool;
    fn cancel_sharp(&mut self);
}

pub struct AgentPasteHandle {
    pub valid: Arc<AtomicBool>,
    pub completion: mpsc::UnboundedReceiver<String>,
}

/// The window key travels with the request. Recheck these details too for
/// automatic reads and clicks confirmed on fresh pictures.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct ClickWindow {
    title: Option<String>,
    window_count: usize,
    text_focus: TextFocus,
}

impl From<&SceneState> for ClickWindow {
    fn from(scene: &SceneState) -> Self {
        Self {
            title: scene.focused_window_title.clone(),
            window_count: scene.window_count,
            text_focus: scene.text_focus,
        }
    }
}

impl ClickWindow {
    pub(crate) fn allows_open(
        &self,
        focus: Option<uuid::Uuid>,
        scene: &SceneState,
        web_app: bool,
    ) -> bool {
        if focus.is_none()
            || focus != scene.focused_window_key
            || scene.window_count == 0
            || self.window_count != scene.window_count
        {
            return false;
        }
        // Ctrl+T leaves the app page alone even if it finished loading.
        // A different browser title could be the user's tab.
        if web_app {
            return [&self.title, &scene.focused_window_title]
                .into_iter()
                .all(|title| {
                    title
                        .as_deref()
                        .is_some_and(|t| crate::agent::task::browser_suffix(t).is_none())
                });
        }
        self.title == scene.focused_window_title && self.text_focus == scene.text_focus
    }
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct AutomaticRead {
    #[serde(flatten)]
    pub window: ClickWindow,
    #[serde(default)]
    pub close_find: bool,
}

impl AutomaticRead {
    fn allows(&self, scene: &SceneState) -> bool {
        scene.can_auto_read(self.close_find)
            && self.window.title == scene.focused_window_title
            && self.window.window_count == scene.window_count
            && (self.window.text_focus == scene.text_focus
                || self.close_find && scene.text_focus == TextFocus::None)
    }
}

#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub enum OpenTarget {
    CurrentTab,
    NewTab,
    WebApp,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub enum AgentAction {
    Move {
        x: u32,
        y: u32,
    },
    Click {
        x: u32,
        y: u32,
        button: u8,
        count: u8,
        modifiers: Vec<u32>,
        #[serde(default)]
        allow_line_change: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        confirmed_window: Option<ClickWindow>,
    },
    Drag {
        from: (u32, u32),
        to: (u32, u32),
    },
    Scroll {
        x: u32,
        y: u32,
        dx: i32,
        dy: i32,
    },
    Key {
        keysyms: Vec<u32>,
    },
    ReplaceTab,
    Open {
        address: String,
        target: OpenTarget,
        window: ClickWindow,
    },
    SubmitAddress,
    ReadAll {
        part: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        automatic: Option<AutomaticRead>,
    },
    Type {
        text: String,
    },
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub enum ActionResult {
    Ok,
    Opened(uuid::Uuid),
    Page(Option<PageText>),
    Rejected(String),
    Stale,
    Preempted {
        partial: bool,
    },
    /// The command may already have run; only a broken transport leaves this state.
    Unknown,
}

#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub enum LeaseEndReason {
    Released,
    Expired,
    Resized,
    Closed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AgentEvent {
    Acquired { lease: u64 },
    Busy,
    Renewed { lease: u64 },
    Result { command: u64, result: ActionResult },
    Preempted { command: Option<u64>, escape: bool },
    StopRequested,
    LeaseEnded { reason: LeaseEndReason },
}

pub enum AgentRequest {
    Acquire {
        events: mpsc::UnboundedSender<AgentEvent>,
    },
    Renew {
        lease: u64,
    },
    Release {
        lease: u64,
    },
    Act {
        lease: u64,
        command: u64,
        frame: u64,
        focus: Option<uuid::Uuid>,
        action: AgentAction,
    },
    Sharp {
        lease: u64,
        request: SharpRequest,
    },
}

#[derive(Clone, Debug)]
enum Step {
    CheckFocus,
    CheckWindow(ClickWindow),
    CheckStale { frame: u64, x: u32, y: u32 },
    Motion { x: f64, y: f64 },
    Button { button: u8, pressed: bool },
    Scroll { dx: f64, dy: f64 },
    Key { keysym: u32, pressed: bool },
    TypeChar { keysym: u32, shift: bool },
    BeginType { text: String },
    Open(OpenTarget, String, ClickWindow),
    WaitForBar(OpenTarget, String, Instant),
    SubmitAddress { opened: bool, until: Instant },
    StartPaste { text: String },
    ReadAll(u32, Option<AutomaticRead>),
}

#[derive(Clone, Debug)]
struct TimedStep {
    at: Instant,
    step: Step,
}

struct PasteWait {
    handle: AgentPasteHandle,
    deadline: Instant,
}

struct RunningAction {
    command: u64,
    focus: Option<uuid::Uuid>,
    allow_line_change: bool,
    steps: VecDeque<TimedStep>,
    dispatched: bool,
    partial: bool,
    paste: Option<PasteWait>,
}

struct Lease {
    id: u64,
    expires_at: Instant,
    epoch: u64,
    size: (u32, u32),
    events: mpsc::UnboundedSender<AgentEvent>,
    action: Option<RunningAction>,
    _observer: ObserverGuard,
}

struct PendingPreemption {
    events: mpsc::UnboundedSender<AgentEvent>,
    command: Option<u64>,
}

struct EscapeState {
    events: mpsc::UnboundedSender<AgentEvent>,
    first_at: Instant,
    open: bool,
    stop_sent: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct HeldKey {
    keycode: u32,
    keysym: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HumanEventDecision {
    Inject,
    Swallow,
    Suppress,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LeaseEnd {
    Graceful(LeaseEndReason),
    Preempted,
}

pub struct AgentSeat {
    requests: mpsc::UnboundedReceiver<AgentRequest>,
    human: Arc<HumanInput>,
    observer: Arc<Observer>,
    lease: Option<Lease>,
    pending_preemption: Option<PendingPreemption>,
    escape: Option<EscapeState>,
    held_keys: Vec<HeldKey>,
    held_buttons: Vec<u8>,
    human_keys: BTreeMap<u32, u32>,
    human_buttons: u32,
    human_motion_mask: u32,
}

impl AgentSeat {
    pub fn new(
        requests: mpsc::UnboundedReceiver<AgentRequest>,
        human: Arc<HumanInput>,
        observer: Arc<Observer>,
    ) -> Self {
        Self {
            requests,
            human,
            observer,
            lease: None,
            pending_preemption: None,
            escape: None,
            held_keys: Vec::new(),
            held_buttons: Vec::new(),
            human_keys: BTreeMap::new(),
            human_buttons: 0,
            human_motion_mask: 0,
        }
    }

    pub fn service<I: AgentInjector>(&mut self, injector: &mut I, now: Instant) {
        while let Ok(request) = self.requests.try_recv() {
            self.handle_request(injector, now, request);
        }
        self.prune_escape(now);
        self.check_lease(injector, now);
        self.poll_paste(injector, now);
        self.run_steps(injector, now);
    }

    /// Releases the lease as soon as the sending thread's epoch mark is visible.
    /// The `Preempted` event itself is delayed until the queued takeover event
    /// arrives; only then is it known whether that event was Escape.
    pub fn preempt_if_epoch_changed<I: AgentInjector>(&mut self, injector: &mut I, now: Instant) {
        if self
            .lease
            .as_ref()
            .is_some_and(|lease| lease.epoch != self.human.epoch())
        {
            self.end_lease(injector, now, LeaseEnd::Preempted);
        }
    }

    pub fn before_human_event<I: AgentInjector>(
        &mut self,
        injector: &mut I,
        ev: &InputEventData,
        now: Instant,
    ) -> HumanEventDecision {
        // A marked event ends the lease even when the epoch matches: it may have
        // been marked just before the lease recorded the epoch.
        let takes_over = ev.human_takeover
            || (self.lease.is_some()
                && ev.event_type == InputEvent::MouseMove
                && ev.button_mask != self.human_motion_mask);
        if takes_over {
            self.end_lease(injector, now, LeaseEnd::Preempted);
        } else {
            self.preempt_if_epoch_changed(injector, now);
        }

        if takes_over && self.consume_preemption_cause(ev, now) {
            return HumanEventDecision::Swallow;
        }
        if self.handle_escape(ev, now) {
            return HumanEventDecision::Swallow;
        }
        // Between the staleness check and the last pointer step a passing mouse
        // must not move the pointer away from the target.
        if ev.event_type == InputEvent::MouseMove && self.pointer_in_use() {
            return HumanEventDecision::Suppress;
        }
        HumanEventDecision::Inject
    }

    fn pointer_in_use(&self) -> bool {
        self.lease
            .as_ref()
            .and_then(|lease| lease.action.as_ref())
            .is_some_and(|action| {
                action.dispatched
                    && action.steps.iter().any(|step| {
                        matches!(
                            step.step,
                            Step::Motion { .. } | Step::Button { .. } | Step::Scroll { .. }
                        )
                    })
            })
    }

    pub fn after_human_event(&mut self, ev: &InputEventData) {
        match ev.event_type {
            InputEvent::MouseMove => {
                self.human_buttons = ev.button_mask;
                self.human_motion_mask = ev.button_mask;
            }
            InputEvent::MouseButton if ev.mouse_button < 32 => {
                let bit = 1u32 << ev.mouse_button;
                if ev.button_pressed {
                    self.human_buttons |= bit;
                } else {
                    self.human_buttons &= !bit;
                }
            }
            InputEvent::Keyboard => {
                if let Some(keycode) = keysym_to_keycode(ev.keysym) {
                    if ev.key_pressed {
                        self.human_keys.insert(keycode, ev.keysym);
                    } else {
                        self.human_keys.remove(&keycode);
                    }
                }
            }
            InputEvent::KeyboardReset => {
                self.human_keys.clear();
                self.human_buttons = 0;
                self.human_motion_mask = 0;
                // The page lost focus, so a swallowed press gets no release.
                if let Some(escape) = self.escape.as_mut() {
                    escape.open = false;
                }
            }
            _ => {}
        }
    }

    fn handle_request<I: AgentInjector>(
        &mut self,
        injector: &mut I,
        now: Instant,
        request: AgentRequest,
    ) {
        match request {
            AgentRequest::Acquire { events } => self.acquire(injector, now, events),
            AgentRequest::Renew { lease } => {
                let valid = self
                    .lease
                    .as_ref()
                    .is_some_and(|current| current.id == lease && now < current.expires_at);
                if !valid {
                    return;
                }
                let mut closed = false;
                if let Some(current) = self.lease.as_mut() {
                    current.expires_at = now + LEASE_TIMEOUT;
                    closed = current.events.send(AgentEvent::Renewed { lease }).is_err();
                }
                if closed {
                    self.end_lease(injector, now, LeaseEnd::Graceful(LeaseEndReason::Closed));
                }
            }
            AgentRequest::Release { lease } => {
                let valid = self
                    .lease
                    .as_ref()
                    .is_some_and(|current| current.id == lease && now < current.expires_at);
                if valid {
                    self.end_lease(injector, now, LeaseEnd::Graceful(LeaseEndReason::Released));
                }
            }
            AgentRequest::Act {
                lease,
                command,
                frame,
                focus,
                action,
            } => self.accept_action(injector, now, lease, command, frame, focus, action),
            // Dropping the request is the refusal.
            AgentRequest::Sharp { lease, request } => {
                let free = self.lease.as_ref().is_some_and(|current| {
                    current.id == lease && now < current.expires_at && current.action.is_none()
                });
                let held = !self.held_keys.is_empty()
                    || !self.held_buttons.is_empty()
                    || !self.human_keys.is_empty()
                    || self.human_buttons != 0;
                if free && !held {
                    injector.start_sharp(request, now);
                }
            }
        }
    }

    fn acquire<I: AgentInjector>(
        &mut self,
        injector: &mut I,
        now: Instant,
        events: mpsc::UnboundedSender<AgentEvent>,
    ) {
        if events.is_closed() {
            return;
        }
        // A pending preemption means a person's event is still on its way.
        if self.lease.is_some()
            || self.pending_preemption.is_some()
            || !self.human_keys.is_empty()
            || self.human_buttons != 0
        {
            let _ = events.send(AgentEvent::Busy);
            return;
        }
        let lease = random_lease_id();
        let acquired = Lease {
            id: lease,
            expires_at: now + LEASE_TIMEOUT,
            epoch: self.human.epoch(),
            size: injector.desktop_size(),
            events: events.clone(),
            action: None,
            _observer: self.observer.observe(),
        };
        self.lease = Some(acquired);
        if events.send(AgentEvent::Acquired { lease }).is_err() {
            self.lease = None;
        }
    }

    fn accept_action<I: AgentInjector>(
        &mut self,
        injector: &mut I,
        now: Instant,
        lease_id: u64,
        command: u64,
        frame: u64,
        focus: Option<uuid::Uuid>,
        action: AgentAction,
    ) {
        let valid = self
            .lease
            .as_ref()
            .is_some_and(|lease| lease.id == lease_id && now < lease.expires_at);
        if !valid {
            return;
        }
        if self
            .lease
            .as_ref()
            .is_some_and(|lease| lease.action.is_some())
        {
            if let Some(lease) = self.lease.as_ref() {
                let _ = lease.events.send(AgentEvent::Result {
                    command,
                    result: ActionResult::Rejected("busy".into()),
                });
            }
            return;
        }
        let size = injector.desktop_size();
        match RunningAction::new(command, focus, action, frame, size, now) {
            Ok(action) => {
                if let Some(lease) = self.lease.as_mut() {
                    lease.action = Some(action);
                }
            }
            Err(reason) => {
                if let Some(lease) = self.lease.as_ref() {
                    let _ = lease.events.send(AgentEvent::Result {
                        command,
                        result: ActionResult::Rejected(reason),
                    });
                }
            }
        }
    }

    fn check_lease<I: AgentInjector>(&mut self, injector: &mut I, now: Instant) -> bool {
        let end = self.lease.as_ref().and_then(|lease| {
            if lease.events.is_closed() {
                Some(LeaseEnd::Graceful(LeaseEndReason::Closed))
            } else if now >= lease.expires_at {
                Some(LeaseEnd::Graceful(LeaseEndReason::Expired))
            } else if injector.desktop_size() != lease.size {
                Some(LeaseEnd::Graceful(LeaseEndReason::Resized))
            } else if lease.epoch != self.human.epoch() {
                Some(LeaseEnd::Preempted)
            } else {
                None
            }
        });
        if let Some(end) = end {
            self.end_lease(injector, now, end);
        }
        self.lease.is_some()
    }

    fn poll_paste<I: AgentInjector>(&mut self, injector: &mut I, now: Instant) {
        enum Outcome {
            Message(String),
            Timeout,
            Disconnected,
        }
        let outcome = {
            let Some(lease) = self.lease.as_mut() else {
                return;
            };
            let Some(action) = lease.action.as_mut() else {
                return;
            };
            let Some(wait) = action.paste.as_mut() else {
                return;
            };
            match wait.handle.completion.try_recv() {
                Ok(message) => Some(Outcome::Message(message)),
                Err(mpsc::error::TryRecvError::Empty) => {
                    (now >= wait.deadline).then_some(Outcome::Timeout)
                }
                Err(mpsc::error::TryRecvError::Disconnected) => Some(Outcome::Disconnected),
            }
        };
        match outcome {
            Some(Outcome::Message(message)) => {
                let status = paste_ack_status(&message);
                if status == "applied" {
                    self.finish_action(injector, now, ActionResult::Ok);
                } else {
                    self.finish_action(injector, now, ActionResult::Rejected(status));
                }
            }
            Some(Outcome::Timeout) => {
                self.finish_action(injector, now, ActionResult::Rejected("timeout".into()));
            }
            Some(Outcome::Disconnected) => {
                self.finish_action(
                    injector,
                    now,
                    ActionResult::Rejected("delivery_failed".into()),
                );
            }
            None => {}
        }
    }

    fn run_steps<I: AgentInjector>(&mut self, injector: &mut I, now: Instant) {
        loop {
            if !self.check_lease(injector, now) {
                return;
            }
            let step = {
                let Some(lease) = self.lease.as_mut() else {
                    return;
                };
                let Some(action) = lease.action.as_mut() else {
                    return;
                };
                if action.paste.is_some() || action.steps.is_empty() {
                    return;
                }
                if !action.dispatched {
                    if injector.sharp_active() {
                        delay_action_start(action, now + STEP_GAP);
                    }
                    if let Some(elapsed) = self.human.last_yield_elapsed(now) {
                        if elapsed < YIELD_QUIET {
                            delay_action_start(action, now + (YIELD_QUIET - elapsed));
                        }
                    }
                }
                if action.steps.front().is_some_and(|step| step.at > now) {
                    return;
                }
                if !action.dispatched {
                    // Freeze once, even for a chord, a drag or a long run of text.
                    if !matches!(
                        action.steps.front().map(|s| &s.step),
                        Some(Step::ReadAll(..))
                    ) {
                        self.observer.before_input(now);
                    }
                    action.dispatched = true;
                }
                action.steps.pop_front()
            };
            let Some(step) = step else {
                return;
            };
            if !self.check_lease(injector, now) {
                return;
            }
            let reading = matches!(step.step, Step::ReadAll(..));
            self.execute_step(injector, now, step.step);
            if reading {
                // The compositor schedules pipe polling and the absolute
                // deadline. A pending copy needs another event loop pass.
                return;
            }
        }
    }

    fn execute_step<I: AgentInjector>(&mut self, injector: &mut I, now: Instant, step: Step) {
        // Text stops as soon as another window takes the focus, for example a
        // dialog opened by the first characters.
        if matches!(
            step,
            Step::TypeChar { .. } | Step::BeginType { .. } | Step::StartPaste { .. }
        ) && self.focus_failure(injector).is_some()
        {
            self.finish_action(
                injector,
                now,
                ActionResult::Rejected("focus_changed".into()),
            );
            return;
        }
        match step {
            Step::CheckFocus => {
                if let Some(result) = self.focus_failure(injector) {
                    self.finish_action(injector, now, result);
                    return;
                }
                let focus = injector.scene().focused_window_key;
                if let Some(action) = self.current_action_mut() {
                    action.focus = focus;
                }
            }
            Step::CheckWindow(expected) => {
                // Recheck after yielding to the person's mouse, just before motion.
                let scene = injector.scene();
                if self.current_action_mut().and_then(|a| a.focus) != scene.focused_window_key
                    || ClickWindow::from(&scene) != expected
                {
                    self.finish_action(injector, now, ActionResult::Stale);
                    return;
                }
            }
            Step::CheckStale { frame, x, y } => {
                // Focus can change while a click waits for the person's mouse to stop.
                let retry = self.current_action_mut().is_some_and(|action| {
                    action.allow_line_change && action.focus == injector.scene().focused_window_key
                });
                if injector.render_staleness(frame, x, y, retry, now) != Staleness::Same {
                    self.finish_action(injector, now, ActionResult::Stale);
                    return;
                }
            }
            Step::Motion { x, y } => {
                injector.motion(x, y, now);
                self.mark_partial();
            }
            Step::Button { button, pressed } => {
                if pressed {
                    self.press_agent_button(injector, button, now);
                } else {
                    self.release_agent_button(injector, button, now);
                }
                self.mark_partial();
            }
            Step::Scroll { dx, dy } => {
                injector.scroll(dx, dy, now);
                self.mark_partial();
            }
            Step::Key { keysym, pressed } => {
                if pressed {
                    self.press_agent_key(injector, keysym, now);
                } else {
                    self.release_agent_key(injector, keysym, now);
                }
                self.mark_partial();
            }
            Step::TypeChar { keysym, shift } => {
                if shift {
                    self.press_agent_key(injector, SHIFT_L, now);
                }
                self.press_agent_key(injector, keysym, now);
                self.release_agent_key(injector, keysym, now);
                if shift {
                    self.release_agent_key(injector, SHIFT_L, now);
                }
                self.mark_partial();
            }
            Step::Open(target, address, window) => {
                let focus = self.current_action_mut().and_then(|a| a.focus);
                let web_app = target == OpenTarget::WebApp;
                if !window.allows_open(focus, &injector.scene(), web_app) {
                    self.finish_action(injector, now, ActionResult::Stale);
                    return;
                }
                let app = injector.focused_app_id().unwrap_or_default();
                let chrome = if web_app {
                    !chrome_browser(&app)
                        && (app.starts_with("chrome-") || app.starts_with("chromium-"))
                } else {
                    chrome_browser(&app)
                };
                if !chrome {
                    self.finish_action(
                        injector,
                        now,
                        ActionResult::Rejected("Open requires a Chrome window".into()),
                    );
                    return;
                }
                let key = if target == OpenTarget::CurrentTab {
                    LOWER_L
                } else {
                    KEY_T
                };
                self.press_agent_key(injector, CTRL_L, now);
                self.tap(injector, key, now);
                self.release_agent_key(injector, CTRL_L, now);
                self.mark_partial();
                self.next_bar_step(now, Step::WaitForBar(target, address, now + BAR_TIMEOUT));
            }
            Step::WaitForBar(target, address, until) => {
                let scene = injector.scene();
                let action = self.current_action_mut().unwrap();
                let origin = action.focus.unwrap();
                // Ctrl+T from an app window alone may move to another surface.
                // Once it does, pin the new focus for the rest of the command.
                let target = if scene.focused_window_key == Some(origin) {
                    target
                } else if target == OpenTarget::WebApp
                    && scene.focused_window_key.is_some()
                    && injector.same_client(origin)
                {
                    action.focus = scene.focused_window_key;
                    OpenTarget::NewTab
                } else {
                    self.finish_action(injector, now, ActionResult::Stale);
                    return;
                };
                let ready = target != OpenTarget::WebApp
                    && (target == OpenTarget::CurrentTab
                        || scene
                            .focused_window_title
                            .as_deref()
                            .is_some_and(crate::agent::task::blank_tab))
                    && injector
                        .focused_app_id()
                        .as_deref()
                        .is_some_and(chrome_browser)
                    && injector.address_bar() == Some(BarSelection::EmptyOrAll);
                if !ready && now < until {
                    self.next_bar_step(now, Step::WaitForBar(target, address, until));
                } else if !ready || now > until || !injector.commit_text(&address) {
                    self.finish_action(
                        injector,
                        now,
                        ActionResult::Rejected(
                            "The Chrome address bar did not get focus. Nothing was typed".into(),
                        ),
                    );
                    return;
                } else {
                    self.next_bar_step(
                        now,
                        Step::SubmitAddress {
                            opened: true,
                            until: now + BAR_TIMEOUT,
                        },
                    );
                }
            }
            Step::SubmitAddress { opened, until } => {
                if self.focus_failure(injector).is_some() {
                    self.finish_action(injector, now, ActionResult::Stale);
                    return;
                }
                let bar = injector
                    .focused_app_id()
                    .as_deref()
                    .filter(|app| chrome_browser(app))
                    .and_then(|_| injector.address_bar());
                // Chrome may still report the pre-insertion selection for a few frames.
                if bar == Some(BarSelection::EmptyOrAll) && now < until {
                    self.next_bar_step(now, Step::SubmitAddress { opened, until });
                    return;
                }
                if opened && bar != Some(BarSelection::End) {
                    self.finish_action(
                        injector,
                        now,
                        ActionResult::Rejected(
                            "Could not confirm the address in Chrome. Enter was not pressed".into(),
                        ),
                    );
                    return;
                }
                if bar == Some(BarSelection::End) {
                    self.tap(injector, KEY_Delete, now);
                }
                self.tap(injector, KEY_Return, now);
                self.mark_partial();
                if opened {
                    let focus = self.current_action_mut().unwrap().focus.unwrap();
                    self.finish_action(injector, now, ActionResult::Opened(focus));
                    return;
                }
            }
            Step::BeginType { text } => {
                if injector.commit_text(&text) {
                    self.mark_partial();
                    self.finish_action(injector, now, ActionResult::Ok);
                    return;
                }
                if let Some(keys) = type_keys(&text).filter(|_| !injector.caps_lock()) {
                    let mut steps = VecDeque::new();
                    let mut at = now;
                    for (keysym, shift) in keys {
                        steps.push_back(TimedStep {
                            at,
                            step: Step::TypeChar { keysym, shift },
                        });
                        at += TYPE_STEP_INTERVAL;
                    }
                    if let Some(action) = self.current_action_mut() {
                        action.steps = steps;
                    }
                } else {
                    if let Some(action) = self.current_action_mut() {
                        action.steps.push_front(TimedStep {
                            at: now,
                            step: Step::StartPaste { text },
                        });
                    }
                }
            }
            Step::ReadAll(part, ref automatic) => {
                if self.focus_failure(injector).is_some()
                    || !readall_app(injector.focused_app_id().as_deref())
                    || automatic
                        .as_ref()
                        .is_some_and(|expected| !expected.allows(&injector.scene()))
                {
                    injector.cancel_read_page();
                    self.finish_action(injector, now, ActionResult::Page(None));
                } else {
                    let find = automatic
                        .as_ref()
                        .filter(|a| a.close_find)
                        .map(|a| a.window.text_focus);
                    match injector.read_page(part, find, now) {
                        Poll::Ready(page) => {
                            self.finish_action(injector, now, ActionResult::Page(page));
                        }
                        Poll::Pending => {
                            if let Some(action) = self.current_action_mut() {
                                action.steps.push_front(TimedStep { at: now, step });
                            }
                        }
                    }
                }
                return;
            }
            Step::StartPaste { text } => {
                let shortcut = if injector
                    .focused_app_id()
                    .is_some_and(|app_id| terminal_app_id(&app_id))
                {
                    Shortcut::CtrlShiftV
                } else {
                    Shortcut::CtrlV
                };
                match injector.begin_paste(Arc::from(text.as_bytes()), shortcut, now) {
                    Ok(handle) => {
                        if let Some(action) = self.current_action_mut() {
                            action.partial = true;
                            action.paste = Some(PasteWait {
                                handle,
                                deadline: now + AGENT_PASTE_TIMEOUT,
                            });
                        }
                    }
                    Err(reason) => {
                        self.finish_action(injector, now, ActionResult::Rejected(reason.into()));
                        return;
                    }
                }
            }
        }
        let complete = self
            .lease
            .as_ref()
            .and_then(|lease| lease.action.as_ref())
            .is_some_and(|action| action.steps.is_empty() && action.paste.is_none());
        if complete {
            self.finish_action(injector, now, ActionResult::Ok);
        }
    }

    fn next_bar_step(&mut self, now: Instant, step: Step) {
        self.current_action_mut()
            .unwrap()
            .steps
            .push_front(TimedStep {
                at: now + BAR_POLL,
                step,
            });
    }

    fn tap<I: AgentInjector>(&mut self, injector: &mut I, key: u32, now: Instant) {
        self.press_agent_key(injector, key, now);
        self.release_agent_key(injector, key, now);
    }

    fn focus_failure<I: AgentInjector>(&self, injector: &I) -> Option<ActionResult> {
        let expected = self
            .lease
            .as_ref()
            .and_then(|lease| lease.action.as_ref())
            .and_then(|action| action.focus);
        let current = injector.scene().focused_window_key;
        if current.is_none() {
            return Some(ActionResult::Rejected("no_focus".into()));
        }
        if expected.is_some_and(|expected| Some(expected) != current) {
            return Some(ActionResult::Stale);
        }
        None
    }

    fn current_action_mut(&mut self) -> Option<&mut RunningAction> {
        self.lease.as_mut()?.action.as_mut()
    }

    fn mark_partial(&mut self) {
        if let Some(action) = self.current_action_mut() {
            action.partial = true;
        }
    }

    fn finish_action<I: AgentInjector>(
        &mut self,
        injector: &mut I,
        now: Instant,
        result: ActionResult,
    ) -> bool {
        let taken = self.lease.as_mut().and_then(|lease| {
            lease
                .action
                .take()
                .map(|action| (lease.events.clone(), action))
        });
        let Some((events, action)) = taken else {
            return false;
        };
        if let Some(wait) = action.paste {
            wait.handle.valid.store(false, Ordering::Release);
        }
        self.release_agent_input(injector, now);
        if events
            .send(AgentEvent::Result {
                command: action.command,
                result,
            })
            .is_err()
        {
            self.end_lease(injector, now, LeaseEnd::Graceful(LeaseEndReason::Closed));
        }
        true
    }

    fn end_lease<I: AgentInjector>(&mut self, injector: &mut I, now: Instant, end: LeaseEnd) {
        let Some(mut lease) = self.lease.take() else {
            return;
        };
        // Includes release, resize, disconnect and takeover before human input.
        injector.cancel_read_page();
        injector.cancel_sharp();
        let action = lease.action.take();
        if let Some(action) = action.as_ref() {
            if let Some(wait) = action.paste.as_ref() {
                wait.handle.valid.store(false, Ordering::Release);
            }
        }
        self.release_agent_input(injector, now);
        if let Some(action) = action {
            let _ = lease.events.send(AgentEvent::Result {
                command: action.command,
                result: ActionResult::Preempted {
                    partial: action.partial,
                },
            });
            if end == LeaseEnd::Preempted {
                self.pending_preemption = Some(PendingPreemption {
                    events: lease.events.clone(),
                    command: Some(action.command),
                });
            }
        } else if end == LeaseEnd::Preempted {
            self.pending_preemption = Some(PendingPreemption {
                events: lease.events.clone(),
                command: None,
            });
        }
        if let LeaseEnd::Graceful(reason) = end {
            if reason != LeaseEndReason::Closed {
                let _ = lease.events.send(AgentEvent::LeaseEnded { reason });
            }
        }
        drop(lease);
    }

    fn consume_preemption_cause(&mut self, ev: &InputEventData, now: Instant) -> bool {
        let Some(pending) = self.pending_preemption.take() else {
            return false;
        };
        let escape = ev.event_type == InputEvent::Keyboard && ev.key_pressed && ev.keysym == ESCAPE;
        let _ = pending.events.send(AgentEvent::Preempted {
            command: pending.command,
            escape,
        });
        if escape {
            self.escape = Some(EscapeState {
                events: pending.events,
                first_at: now,
                open: true,
                stop_sent: false,
            });
        }
        escape
    }

    fn handle_escape(&mut self, ev: &InputEventData, now: Instant) -> bool {
        if ev.event_type != InputEvent::Keyboard || ev.keysym != ESCAPE {
            return false;
        }
        let Some(state) = self.escape.as_mut() else {
            return false;
        };
        if ev.key_pressed {
            if state.open {
                return true;
            }
            if now.duration_since(state.first_at) <= ESCAPE_WINDOW {
                state.open = true;
                if !state.stop_sent {
                    state.stop_sent = true;
                    let _ = state.events.send(AgentEvent::StopRequested);
                }
                return true;
            }
            self.escape = None;
            return false;
        }
        if state.open {
            state.open = false;
            return true;
        }
        if now.duration_since(state.first_at) <= ESCAPE_WINDOW {
            return true;
        }
        self.escape = None;
        false
    }

    fn prune_escape(&mut self, now: Instant) {
        if self
            .pending_preemption
            .as_ref()
            .is_some_and(|p| p.events.is_closed())
        {
            self.pending_preemption = None;
        }
        if self
            .escape
            .as_ref()
            .is_some_and(|state| !state.open && now.duration_since(state.first_at) > ESCAPE_WINDOW)
        {
            self.escape = None;
        }
    }

    fn press_agent_key<I: AgentInjector>(&mut self, injector: &mut I, keysym: u32, now: Instant) {
        let Some(keycode) = keysym_to_keycode(keysym) else {
            return;
        };
        if self.agent_holds_key(keycode) {
            return;
        }
        if !self.human_keys.contains_key(&keycode) {
            injector.key(keysym, true, now);
        }
        self.held_keys.push(HeldKey { keycode, keysym });
    }

    fn release_agent_key<I: AgentInjector>(&mut self, injector: &mut I, keysym: u32, now: Instant) {
        let Some(keycode) = keysym_to_keycode(keysym) else {
            return;
        };
        let Some(index) = self
            .held_keys
            .iter()
            .rposition(|held| held.keycode == keycode)
        else {
            return;
        };
        let held = self.held_keys.remove(index);
        if !self.human_keys.contains_key(&keycode) {
            injector.key(held.keysym, false, now);
        }
    }

    fn press_agent_button<I: AgentInjector>(&mut self, injector: &mut I, button: u8, now: Instant) {
        if self.held_buttons.contains(&button) {
            return;
        }
        injector.button(button, true, now);
        self.held_buttons.push(button);
    }

    fn release_agent_button<I: AgentInjector>(
        &mut self,
        injector: &mut I,
        button: u8,
        now: Instant,
    ) {
        if let Some(index) = self.held_buttons.iter().rposition(|held| *held == button) {
            self.held_buttons.remove(index);
            injector.button(button, false, now);
        }
    }

    fn release_agent_input<I: AgentInjector>(&mut self, injector: &mut I, now: Instant) {
        let buttons: Vec<_> = self.held_buttons.drain(..).rev().collect();
        for button in buttons {
            injector.button(button, false, now);
        }
        let keys: Vec<_> = self.held_keys.drain(..).rev().collect();
        for key in keys {
            if !self.human_keys.contains_key(&key.keycode) {
                injector.key(key.keysym, false, now);
            }
        }
    }

    pub fn agent_holds_key(&self, keycode: u32) -> bool {
        self.held_keys.iter().any(|held| held.keycode == keycode)
    }
}

impl RunningAction {
    fn new(
        command: u64,
        focus: Option<uuid::Uuid>,
        action: AgentAction,
        frame: u64,
        size: (u32, u32),
        start: Instant,
    ) -> Result<Self, String> {
        let mut steps = VecDeque::new();
        let mut allow_line_change = false;
        match action {
            AgentAction::Move { x, y } => {
                valid_point(x, y, size)?;
                steps.push_back(TimedStep {
                    at: start,
                    step: Step::Motion {
                        x: x as f64,
                        y: y as f64,
                    },
                });
            }
            AgentAction::Click {
                x,
                y,
                button,
                count,
                modifiers,
                allow_line_change: retry,
                confirmed_window,
            } => {
                valid_point(x, y, size)?;
                if button > 4 {
                    return Err("invalid_button".into());
                }
                if !(1..=3).contains(&count) {
                    return Err("invalid_count".into());
                }
                validate_keysyms(&modifiers)?;
                let single = button == 0 && count == 1 && modifiers.is_empty();
                allow_line_change = retry && single;
                let mut at = start;
                steps.push_back(TimedStep {
                    at,
                    step: match confirmed_window {
                        Some(window) if single && focus.is_some() => Step::CheckWindow(window),
                        _ => Step::CheckStale { frame, x, y },
                    },
                });
                push_step(
                    &mut steps,
                    &mut at,
                    Duration::ZERO,
                    Step::Motion {
                        x: x as f64,
                        y: y as f64,
                    },
                );
                for &keysym in &modifiers {
                    push_step(
                        &mut steps,
                        &mut at,
                        Duration::ZERO,
                        Step::Key {
                            keysym,
                            pressed: true,
                        },
                    );
                }
                for click in 0..count {
                    push_step(
                        &mut steps,
                        &mut at,
                        if click == 0 { Duration::ZERO } else { KEY_GAP },
                        Step::Button {
                            button,
                            pressed: true,
                        },
                    );
                    push_step(
                        &mut steps,
                        &mut at,
                        CLICK_HOLD,
                        Step::Button {
                            button,
                            pressed: false,
                        },
                    );
                    if click + 1 < count {
                        at += CLICK_REPEAT - CLICK_HOLD;
                    }
                }
                for &keysym in modifiers.iter().rev() {
                    push_step(
                        &mut steps,
                        &mut at,
                        KEY_GAP,
                        Step::Key {
                            keysym,
                            pressed: false,
                        },
                    );
                }
            }
            AgentAction::Drag { from, to } => {
                valid_point(from.0, from.1, size)?;
                valid_point(to.0, to.1, size)?;
                let mut at = start;
                steps.push_back(TimedStep {
                    at,
                    step: Step::CheckStale {
                        frame,
                        x: from.0,
                        y: from.1,
                    },
                });
                push_step(
                    &mut steps,
                    &mut at,
                    Duration::ZERO,
                    Step::Motion {
                        x: from.0 as f64,
                        y: from.1 as f64,
                    },
                );
                push_step(
                    &mut steps,
                    &mut at,
                    STEP_GAP,
                    Step::Button {
                        button: 0,
                        pressed: true,
                    },
                );
                let interval = DRAG_DURATION / DRAG_STEPS as u32;
                for index in 1..=DRAG_STEPS {
                    let fraction = index as f64 / DRAG_STEPS as f64;
                    let x = from.0 as f64 + (to.0 as f64 - from.0 as f64) * fraction;
                    let y = from.1 as f64 + (to.1 as f64 - from.1 as f64) * fraction;
                    push_step(&mut steps, &mut at, interval, Step::Motion { x, y });
                }
                push_step(
                    &mut steps,
                    &mut at,
                    STEP_GAP,
                    Step::Button {
                        button: 0,
                        pressed: false,
                    },
                );
            }
            AgentAction::Scroll { x, y, dx, dy } => {
                valid_point(x, y, size)?;
                if (dx == 0 && dy == 0)
                    || dx.unsigned_abs() as f64 > crate::input::scroll::MAX_SCROLL_PIXELS
                    || dy.unsigned_abs() as f64 > crate::input::scroll::MAX_SCROLL_PIXELS
                {
                    return Err("invalid_scroll".into());
                }
                steps.push_back(TimedStep {
                    at: start,
                    step: Step::Motion {
                        x: x as f64,
                        y: y as f64,
                    },
                });
                let largest = dx.abs().max(dy.abs());
                let parts = (largest + SCROLL_STEP_PIXELS - 1) / SCROLL_STEP_PIXELS;
                // Horizontal wheel steps use integer v120 units. Send whole
                // notches first so even a one-pixel remainder survives.
                let parts = if dy == 0 { parts } else { parts.max(3) };
                let mut at = start;
                let mut remaining_x = dx;
                for _ in 0..parts {
                    let step_x = if dy == 0 {
                        let step = remaining_x.clamp(-SCROLL_STEP_PIXELS, SCROLL_STEP_PIXELS);
                        remaining_x -= step;
                        step as f64
                    } else {
                        dx as f64 / parts as f64
                    };
                    push_step(
                        &mut steps,
                        &mut at,
                        SCROLL_STEP_INTERVAL,
                        Step::Scroll {
                            dx: step_x,
                            dy: dy as f64 / parts as f64,
                        },
                    );
                }
            }
            AgentAction::Key { keysyms } => {
                if keysyms.is_empty() {
                    return Err("empty_chord".into());
                }
                validate_keysyms(&keysyms)?;
                let mut at = start;
                steps.push_back(TimedStep {
                    at,
                    step: Step::CheckFocus,
                });
                for (index, &keysym) in keysyms.iter().enumerate() {
                    push_step(
                        &mut steps,
                        &mut at,
                        if index == 0 { Duration::ZERO } else { KEY_GAP },
                        Step::Key {
                            keysym,
                            pressed: true,
                        },
                    );
                }
                at += Duration::from_millis(12);
                for &keysym in keysyms.iter().rev() {
                    steps.push_back(TimedStep {
                        at,
                        step: Step::Key {
                            keysym,
                            pressed: false,
                        },
                    });
                    at += KEY_GAP;
                }
            }
            AgentAction::Open {
                address,
                target,
                window,
            } => {
                if focus.is_none() {
                    return Err("no_focus".into());
                }
                steps.push_back(TimedStep {
                    at: start,
                    step: Step::Open(target, address, window),
                });
            }
            AgentAction::SubmitAddress => {
                steps.push_back(TimedStep {
                    at: start,
                    step: Step::CheckFocus,
                });
                steps.push_back(TimedStep {
                    at: start + BAR_POLL,
                    step: Step::SubmitAddress {
                        opened: false,
                        until: start + BAR_TIMEOUT,
                    },
                });
            }
            AgentAction::ReplaceTab => {
                steps.push_back(TimedStep {
                    at: start,
                    step: Step::CheckFocus,
                });
                let combos = [[CTRL_L, KEY_T], [CTRL_L, PAGE_UP], [CTRL_L, KEY_W]];
                let mut at = start;
                for keysyms in combos.iter() {
                    for (index, &keysym) in keysyms.iter().enumerate() {
                        push_step(
                            &mut steps,
                            &mut at,
                            if index == 0 { Duration::ZERO } else { KEY_GAP },
                            Step::Key {
                                keysym,
                                pressed: true,
                            },
                        );
                    }
                    at += Duration::from_millis(12);
                    for &keysym in keysyms.iter().rev() {
                        steps.push_back(TimedStep {
                            at,
                            step: Step::Key {
                                keysym,
                                pressed: false,
                            },
                        });
                        at += KEY_GAP;
                    }
                }
            }
            AgentAction::ReadAll { part, automatic } => {
                steps.push_back(TimedStep {
                    at: start,
                    step: Step::ReadAll(part, automatic),
                });
            }
            AgentAction::Type { text } => {
                if text.is_empty() {
                    return Err("empty_text".into());
                }
                if text.len() > crate::clipboard::MAX_CLIPBOARD_BYTES {
                    return Err("too_long".into());
                }
                let mut at = start;
                steps.push_back(TimedStep {
                    at,
                    step: Step::CheckFocus,
                });
                push_step(
                    &mut steps,
                    &mut at,
                    Duration::ZERO,
                    Step::BeginType { text },
                );
            }
        }
        Ok(Self {
            command,
            focus,
            allow_line_change,
            steps,
            dispatched: false,
            partial: false,
            paste: None,
        })
    }
}

fn random_lease_id() -> u64 {
    loop {
        let id = uuid::Uuid::new_v4().as_u128() as u64;
        if id != 0 {
            return id;
        }
    }
}

fn valid_point(x: u32, y: u32, size: (u32, u32)) -> Result<(), String> {
    if x < size.0 && y < size.1 {
        Ok(())
    } else {
        Err("invalid_coordinates".into())
    }
}

fn validate_keysyms(keysyms: &[u32]) -> Result<(), String> {
    if keysyms
        .iter()
        .all(|keysym| keysym_to_keycode(*keysym).is_some())
    {
        Ok(())
    } else {
        Err("unknown_keysym".into())
    }
}

fn push_step(steps: &mut VecDeque<TimedStep>, at: &mut Instant, delay: Duration, step: Step) {
    *at += delay;
    steps.push_back(TimedStep { at: *at, step });
}

fn delay_action_start(action: &mut RunningAction, new_start: Instant) {
    let Some(first) = action.steps.front() else {
        return;
    };
    if new_start <= first.at {
        return;
    }
    let delay = new_start.duration_since(first.at);
    for step in &mut action.steps {
        step.at += delay;
    }
}

fn type_keys(text: &str) -> Option<Vec<(u32, bool)>> {
    if text.chars().count() > TYPE_KEY_LIMIT {
        return None;
    }
    text.chars()
        .map(|c| {
            if !(' '..='~').contains(&c) {
                return None;
            }
            let keysym = c as u32;
            keysym_to_keycode(keysym)?;
            let shift = c.is_ascii_uppercase() || "!@#$%^&*()_+{}|:\"~<>?".contains(c);
            Some((keysym, shift))
        })
        .collect()
}

fn chrome_browser(id: &str) -> bool {
    id.starts_with("ivnc-chrome-")
        || matches!(id, "google-chrome" | "chromium" | "chromium-browser")
}

pub(super) fn readall_app(app_id: Option<&str>) -> bool {
    app_id.is_some_and(|id| !id.trim().is_empty() && !terminal_app_id(id))
}

fn terminal_app_id(app_id: &str) -> bool {
    let id = app_id.to_ascii_lowercase();
    let id = id.trim().strip_suffix(".desktop").unwrap_or(id.trim());
    id.contains("terminal")
        || id == "org.gnome.console"
        || matches!(
            id.rsplit('.').next().unwrap_or_default(),
            "alacritty"
                | "kitty"
                | "wezterm"
                | "foot"
                | "konsole"
                | "xterm"
                | "uxterm"
                | "ghostty"
                | "tilix"
                | "terminator"
                | "kgx"
                | "ptyxis"
                | "contour"
                | "footclient"
                | "xterm-256color"
                | "rio"
                | "wezterm-gui"
                | "yakuake"
                | "guake"
                | "terminology"
                | "st"
                | "urxvt"
                | "rxvt"
        )
}

fn paste_ack_status(message: &str) -> String {
    message
        .strip_prefix("paste_ack,")
        .and_then(|body| serde_json::from_str::<serde_json::Value>(body).ok())
        .and_then(|value| value["status"].as_str().map(str::to_owned))
        .unwrap_or_else(|| "delivery_failed".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::human::HumanInputSender;

    #[derive(Clone, Debug, PartialEq)]
    enum Rec {
        Motion(f64, f64),
        Button(u8, bool),
        Scroll(f64, f64),
        Key(u32, bool),
        Commit(usize),
        Paste(Shortcut, usize),
        Render(bool),
        Read,
        ReadFind(TextFocus),
        CancelRead,
        Human,
        Sharp,
        CancelSharp,
    }

    struct Fake {
        size: (u32, u32),
        records: Vec<Rec>,
        commit_enabled: bool,
        caps_lock: bool,
        scene: SceneState,
        app_id: Option<String>,
        bar: Option<BarSelection>,
        same_client: bool,
        staleness: Staleness,
        paste_replies: Vec<mpsc::UnboundedSender<String>>,
        paste_valids: Vec<Arc<AtomicBool>>,
        sharp: Option<SharpRequest>,
    }

    impl Fake {
        fn new() -> Self {
            Self {
                size: (800, 600),
                records: Vec::new(),
                commit_enabled: false,
                caps_lock: false,
                scene: SceneState {
                    focused_window_key: Some(uuid::Uuid::new_v4()),
                    focused_window_title: Some("Window".into()),
                    window_count: 1,
                    ..SceneState::default()
                },
                app_id: None,
                bar: None,
                same_client: true,
                staleness: Staleness::Same,
                paste_replies: Vec::new(),
                paste_valids: Vec::new(),
                sharp: None,
            }
        }

        fn held_input(&self) -> bool {
            let mut keys = std::collections::BTreeMap::<u32, i32>::new();
            let mut buttons = std::collections::BTreeMap::<u8, i32>::new();
            for rec in &self.records {
                match *rec {
                    Rec::Key(key, down) => {
                        *keys.entry(key).or_default() += if down { 1 } else { -1 }
                    }
                    Rec::Button(button, down) => {
                        *buttons.entry(button).or_default() += if down { 1 } else { -1 }
                    }
                    _ => {}
                }
            }
            keys.values().any(|count| *count > 0) || buttons.values().any(|count| *count > 0)
        }
    }

    impl AgentInjector for Fake {
        fn desktop_size(&self) -> (u32, u32) {
            self.size
        }
        fn motion(&mut self, x: f64, y: f64, _now: Instant) {
            self.records.push(Rec::Motion(x, y));
        }
        fn button(&mut self, button: u8, pressed: bool, _now: Instant) {
            self.records.push(Rec::Button(button, pressed));
        }
        fn scroll(&mut self, dx: f64, dy: f64, _now: Instant) {
            self.records.push(Rec::Scroll(dx, dy));
        }
        fn key(&mut self, keysym: u32, pressed: bool, _now: Instant) {
            self.records.push(Rec::Key(keysym, pressed));
        }
        fn commit_text(&mut self, text: &str) -> bool {
            self.records.push(Rec::Commit(text.len()));
            self.commit_enabled
        }
        fn begin_paste(
            &mut self,
            text: Arc<[u8]>,
            shortcut: Shortcut,
            _now: Instant,
        ) -> Result<AgentPasteHandle, &'static str> {
            self.records.push(Rec::Paste(shortcut, text.len()));
            let (reply, completion) = mpsc::unbounded_channel();
            let valid = Arc::new(AtomicBool::new(true));
            self.paste_replies.push(reply);
            self.paste_valids.push(valid.clone());
            Ok(AgentPasteHandle { valid, completion })
        }
        fn read_page(
            &mut self,
            _: u32,
            find: Option<TextFocus>,
            _: Instant,
        ) -> Poll<Option<PageText>> {
            self.records.push(find.map_or(Rec::Read, Rec::ReadFind));
            Poll::Pending
        }
        fn cancel_read_page(&mut self) {
            if matches!(self.records.last(), Some(Rec::Read | Rec::ReadFind(_))) {
                self.records.push(Rec::CancelRead);
            }
        }
        fn caps_lock(&self) -> bool {
            self.caps_lock
        }
        fn scene(&self) -> SceneState {
            self.scene.clone()
        }
        fn focused_app_id(&self) -> Option<String> {
            self.app_id.clone()
        }
        fn same_client(&self, _: uuid::Uuid) -> bool {
            self.same_client
        }
        fn address_bar(&self) -> Option<BarSelection> {
            self.bar
        }
        fn render_staleness(
            &mut self,
            _frame: u64,
            _x: u32,
            _y: u32,
            allow_line_change: bool,
            _now: Instant,
        ) -> Staleness {
            self.records.push(Rec::Render(allow_line_change));
            self.staleness
        }
        fn start_sharp(&mut self, request: SharpRequest, _: Instant) {
            self.records.push(Rec::Sharp);
            self.sharp = Some(request);
        }
        fn sharp_active(&self) -> bool {
            self.sharp.is_some()
        }
        fn cancel_sharp(&mut self) {
            if self.sharp.take().is_some() {
                self.records.push(Rec::CancelSharp);
            }
        }
    }

    struct Harness {
        seat: AgentSeat,
        fake: Fake,
        requests: mpsc::UnboundedSender<AgentRequest>,
        events_tx: mpsc::UnboundedSender<AgentEvent>,
        events: mpsc::UnboundedReceiver<AgentEvent>,
        human_tx: HumanInputSender,
        human_rx: mpsc::UnboundedReceiver<InputEventData>,
        base: Instant,
    }

    impl Harness {
        fn new() -> Self {
            let base = Instant::now();
            let human = Arc::new(HumanInput::new(base));
            let observer = Arc::new(Observer::new());
            let (requests, request_rx) = mpsc::unbounded_channel();
            let (events_tx, events) = mpsc::unbounded_channel();
            let (input_tx, human_rx) = mpsc::unbounded_channel();
            let human_tx = HumanInputSender::new(input_tx, human.clone());
            Self {
                seat: AgentSeat::new(request_rx, human, observer),
                fake: Fake::new(),
                requests,
                events_tx,
                events,
                human_tx,
                human_rx,
                base,
            }
        }

        fn acquire(&mut self, now: Instant) -> u64 {
            self.requests
                .send(AgentRequest::Acquire {
                    events: self.events_tx.clone(),
                })
                .unwrap();
            self.seat.service(&mut self.fake, now);
            match self.events.try_recv().unwrap() {
                AgentEvent::Acquired { lease } => lease,
                other => panic!("expected acquire, got {other:?}"),
            }
        }

        fn act(&mut self, lease: u64, command: u64, action: AgentAction) {
            self.requests
                .send(AgentRequest::Act {
                    lease,
                    command,
                    frame: 7,
                    focus: None,
                    action,
                })
                .unwrap();
        }

        fn human_event(&mut self, event: InputEventData, now: Instant) -> InputEventData {
            self.human_tx.send_at(event, now).unwrap();
            self.human_rx.try_recv().unwrap()
        }

        fn takeover(&mut self, event: InputEventData, now: Instant) -> HumanEventDecision {
            let event = self.human_event(event, now);
            let decision = self.seat.before_human_event(&mut self.fake, &event, now);
            self.fake.records.push(Rec::Human);
            if decision == HumanEventDecision::Inject {
                self.seat.after_human_event(&event);
            }
            decision
        }
    }

    fn keyboard(keysym: u32, pressed: bool) -> InputEventData {
        InputEventData {
            event_type: InputEvent::Keyboard,
            keysym,
            key_pressed: pressed,
            ..Default::default()
        }
    }

    fn mouse_button() -> InputEventData {
        InputEventData {
            event_type: InputEvent::MouseButton,
            mouse_button: 0,
            button_pressed: true,
            ..Default::default()
        }
    }

    fn ack(status: &str) -> String {
        format!("paste_ack,{{\"id\":0,\"status\":\"{status}\",\"revision\":1}}")
    }

    fn next_step_at(h: &Harness) -> Option<Instant> {
        h.seat
            .lease
            .as_ref()?
            .action
            .as_ref()?
            .steps
            .front()
            .map(|step| step.at)
    }

    fn queue_open(target: OpenTarget) -> Harness {
        let mut h = Harness::new();
        let lease = h.acquire(h.base);
        h.fake.app_id = Some(
            if target == OpenTarget::WebApp {
                "chrome-example-Default"
            } else {
                "ivnc-chrome-test"
            }
            .into(),
        );
        h.fake.commit_enabled = true;
        h.requests
            .send(AgentRequest::Act {
                lease,
                command: 1,
                frame: 1,
                focus: h.fake.scene.focused_window_key,
                action: AgentAction::Open {
                    address: "https://example.org".into(),
                    target,
                    window: (&h.fake.scene).into(),
                },
            })
            .unwrap();
        h
    }

    fn begin_open(target: OpenTarget) -> Harness {
        let mut h = queue_open(target);
        h.seat.service(&mut h.fake, h.base);
        h
    }

    fn advance_bar(h: &mut Harness) {
        let next = next_step_at(h).unwrap();
        h.seat.service(&mut h.fake, next);
    }

    #[test]
    fn open_waits_for_chrome_then_types_deletes_and_confirms_once() {
        for target in [
            OpenTarget::CurrentTab,
            OpenTarget::NewTab,
            OpenTarget::WebApp,
        ] {
            let mut h = queue_open(target);
            if target == OpenTarget::WebApp {
                h.fake.scene.focused_window_title = Some("豆瓣".into());
                h.fake.scene.text_focus = TextFocus::Text;
                h.fake.staleness = Staleness::Unknown;
            }
            h.seat.service(&mut h.fake, h.base);
            let key = if target == OpenTarget::CurrentTab {
                LOWER_L
            } else {
                KEY_T
            };
            assert_eq!(
                h.fake.records,
                [
                    Rec::Key(CTRL_L, true),
                    Rec::Key(key, true),
                    Rec::Key(key, false),
                    Rec::Key(CTRL_L, false)
                ]
            );
            h.fake.records.clear();
            advance_bar(&mut h);
            assert!(h.fake.records.is_empty());
            if target == OpenTarget::WebApp {
                h.fake.scene.focused_window_key = Some(uuid::Uuid::new_v4());
                h.fake.app_id = Some("ivnc-chrome-test".into());
            }
            if target != OpenTarget::CurrentTab {
                h.fake.scene.focused_window_title = Some("New Tab - Google Chrome".into());
            }
            h.fake.bar = Some(BarSelection::EmptyOrAll);
            advance_bar(&mut h);
            advance_bar(&mut h); // The old selection is still visible.
            assert_eq!(h.fake.records, [Rec::Commit(19)]);
            h.fake.bar = Some(BarSelection::End);
            advance_bar(&mut h);
            assert_eq!(
                h.fake.records,
                [
                    Rec::Commit(19),
                    Rec::Key(KEY_Delete, true),
                    Rec::Key(KEY_Delete, false),
                    Rec::Key(KEY_Return, true),
                    Rec::Key(KEY_Return, false),
                ]
            );
            assert_eq!(
                h.events.try_recv().unwrap(),
                AgentEvent::Result {
                    command: 1,
                    result: ActionResult::Opened(h.fake.scene.focused_window_key.unwrap()),
                }
            );
            assert!(!h.fake.held_input());
        }
    }

    #[test]
    fn open_rechecks_the_window_before_sending_the_shortcut() {
        for target in [
            OpenTarget::CurrentTab,
            OpenTarget::NewTab,
            OpenTarget::WebApp,
        ] {
            let mut h = queue_open(target);
            h.fake.scene.focused_window_title = Some("Personal - Google Chrome".into());
            h.seat.service(&mut h.fake, h.base);
            assert!(h.fake.records.is_empty());
            assert!(matches!(
                h.events.try_recv(),
                Ok(AgentEvent::Result {
                    result: ActionResult::Stale,
                    ..
                })
            ));
        }
        for change in ["focus", "dialog", "browser", "takeover"] {
            let mut h = queue_open(OpenTarget::WebApp);
            match change {
                "focus" => h.fake.scene.focused_window_key = Some(uuid::Uuid::new_v4()),
                "dialog" => h.fake.scene.window_count += 1,
                "browser" => h.fake.app_id = Some("chromium-browser".into()),
                _ => {
                    h.takeover(mouse_button(), h.base);
                }
            }
            h.seat.service(&mut h.fake, h.base);
            assert!(h.fake.records.iter().all(|r| *r == Rec::Human), "{change}");
        }
    }

    #[test]
    fn open_times_out_or_loses_focus_without_typing_into_a_field_or_another_window() {
        for target in [
            OpenTarget::WebApp,
            OpenTarget::CurrentTab,
            OpenTarget::NewTab,
        ] {
            let mut h = begin_open(target);
            h.fake.scene.text_focus = TextFocus::Text;
            h.seat.service(&mut h.fake, h.base + BAR_TIMEOUT);
            assert!(matches!(h.events.try_recv(), Ok(AgentEvent::Result {
                result: ActionResult::Rejected(s), ..
            }) if s.contains("Nothing was typed")));
            assert!(!h.fake.held_input());
            assert_eq!(h.fake.records.len(), 4);

            let mut h = begin_open(target);
            h.fake.scene.focused_window_key = Some(uuid::Uuid::new_v4());
            h.fake.scene.focused_window_title = Some("New Tab - Google Chrome".into());
            h.fake.app_id = Some("google-chrome".into());
            h.fake.same_client = false;
            h.fake.bar = Some(BarSelection::EmptyOrAll);
            advance_bar(&mut h);
            assert!(matches!(
                h.events.try_recv(),
                Ok(AgentEvent::Result {
                    result: ActionResult::Stale,
                    ..
                })
            ));
            assert_eq!(h.fake.records.len(), 4);
            assert!(!h.fake.held_input());
        }
    }

    #[test]
    fn takeover_cancels_open_before_and_after_text_without_leaving_keys_down() {
        for typed in [false, true] {
            let mut h = begin_open(OpenTarget::CurrentTab);
            if typed {
                h.fake.bar = Some(BarSelection::EmptyOrAll);
                advance_bar(&mut h);
            }
            h.fake.bar = Some(BarSelection::End);
            h.takeover(mouse_button(), h.base + BAR_POLL + Duration::from_millis(1));
            h.seat.service(&mut h.fake, h.base + BAR_TIMEOUT);
            assert!(h.seat.lease.is_none());
            assert_eq!(h.fake.records.len(), 5 + usize::from(typed));
            assert!(!h.fake.held_input());
        }
    }

    #[test]
    fn address_confirmation_only_deletes_at_the_end_of_the_chrome_bar() {
        for (app, bar, delete) in [
            ("google-chrome", Some(BarSelection::End), true),
            ("google-chrome", Some(BarSelection::Middle), false),
            ("google-chrome", None, false),
            ("editor", Some(BarSelection::End), false),
        ] {
            let mut h = Harness::new();
            h.fake.app_id = Some(app.into());
            h.fake.bar = bar;
            let lease = h.acquire(h.base);
            h.act(lease, 1, AgentAction::SubmitAddress);
            h.seat.service(&mut h.fake, h.base);
            advance_bar(&mut h);
            assert_eq!(h.fake.records.contains(&Rec::Key(KEY_Delete, true)), delete);
            assert_eq!(h.fake.records.len(), if delete { 4 } else { 2 });
            assert_eq!(h.fake.records.last(), Some(&Rec::Key(KEY_Return, false)));
            assert!(!h.fake.held_input());
        }
    }

    fn planned_step_count(action: &AgentAction) -> usize {
        if let AgentAction::Type { text } = action {
            return text.chars().count();
        }
        let start = Instant::now();
        RunningAction::new(0, None, action.clone(), 0, (800, 600), start)
            .unwrap()
            .steps
            .into_iter()
            .map(|step| step.at)
            .collect::<std::collections::BTreeSet<_>>()
            .len()
    }

    #[test]
    fn readall_never_sends_copy_to_terminals_or_an_unidentified_app() {
        for id in [
            None,
            Some("org.gnome.Terminal"),
            Some("org.gnome.Console"),
            Some("org.kde.yakuake.desktop"),
            Some("org.kde.konsole"),
            Some("com.mitchellh.ghostty"),
            Some("org.gnome.Ptyxis"),
            Some("foot"),
            Some("kitty"),
        ] {
            let mut h = Harness::new();
            h.fake.app_id = id.map(str::to_owned);
            let lease = h.acquire(h.base);
            h.act(
                lease,
                1,
                AgentAction::ReadAll {
                    part: 1,
                    automatic: None,
                },
            );
            h.seat.service(&mut h.fake, h.base);
            assert!(h.fake.records.is_empty(), "{id:?}");
            assert_eq!(
                h.events.try_recv().unwrap(),
                AgentEvent::Result {
                    command: 1,
                    result: ActionResult::Page(None)
                }
            );
        }
    }

    #[test]
    fn readall_automatic_can_start_in_a_stable_second_browser_window() {
        let mut h = Harness::new();
        h.fake.app_id = Some("browser".into());
        h.fake.scene.can_read_page = true;
        h.fake.scene.focused_window_title = Some("Results - Google Chrome".into());
        h.fake.scene.window_count = 2;
        let lease = h.acquire(h.base);
        h.act(
            lease,
            1,
            AgentAction::ReadAll {
                part: 1,
                automatic: Some(AutomaticRead {
                    window: ClickWindow::from(&h.fake.scene),
                    close_find: false,
                }),
            },
        );
        h.seat.service(&mut h.fake, h.base);
        assert_eq!(h.fake.records, [Rec::Read]);
    }

    #[test]
    fn readall_automatic_checks_the_live_window_before_and_during_the_copy() {
        for change in ["input", "password", "dialog", "title", "blocked"] {
            for started in [false, true] {
                let mut h = Harness::new();
                h.fake.app_id = Some("browser".into());
                h.fake.scene.can_read_page = true;
                let lease = h.acquire(h.base);
                h.act(
                    lease,
                    1,
                    AgentAction::ReadAll {
                        part: 1,
                        automatic: Some(AutomaticRead {
                            window: ClickWindow::from(&h.fake.scene),
                            close_find: false,
                        }),
                    },
                );
                if started {
                    h.seat.service(&mut h.fake, h.base);
                    assert_eq!(h.fake.records, [Rec::Read]);
                }
                match change {
                    "input" => h.fake.scene.text_focus = TextFocus::Text,
                    "password" => h.fake.scene.text_focus = TextFocus::Password,
                    "dialog" => h.fake.scene.window_count += 1,
                    "title" => h.fake.scene.focused_window_title = Some("Other".into()),
                    _ => h.fake.scene.can_read_page = false,
                }
                h.seat.service(&mut h.fake, h.base);
                if started {
                    assert_eq!(h.fake.records, [Rec::Read, Rec::CancelRead]);
                } else {
                    assert!(h.fake.records.is_empty());
                }
                assert_eq!(
                    h.events.try_recv().unwrap(),
                    AgentEvent::Result {
                        command: 1,
                        result: ActionResult::Page(None)
                    }
                );
            }
        }
    }

    #[test]
    fn readall_rechecks_the_window_and_lease_between_escape_and_copy() {
        for change in [
            "page", "window", "dialog", "password", "app", "takeover", "release", "expire",
        ] {
            let mut h = Harness::new();
            h.fake.app_id = Some("chromium".into());
            h.fake.scene.can_read_page = true;
            h.fake.scene.text_focus = TextFocus::Text;
            let lease = h.acquire(h.base);
            h.requests
                .send(AgentRequest::Act {
                    lease,
                    command: 1,
                    frame: 7,
                    focus: h.fake.scene.focused_window_key,
                    action: AgentAction::ReadAll {
                        part: 1,
                        automatic: Some(AutomaticRead {
                            window: (&h.fake.scene).into(),
                            close_find: true,
                        }),
                    },
                })
                .unwrap();
            h.seat.service(&mut h.fake, h.base);
            let poll = Rec::ReadFind(TextFocus::Text);
            assert_eq!(h.fake.records, [poll.clone()]);
            h.fake.scene.text_focus = TextFocus::None;
            let mut now = h.base + Duration::from_millis(100);
            match change {
                "window" => h.fake.scene.focused_window_key = Some(uuid::Uuid::new_v4()),
                "dialog" => h.fake.scene.window_count += 1,
                "password" => h.fake.scene.text_focus = TextFocus::Password,
                "app" => h.fake.app_id = None,
                "takeover" => {
                    h.takeover(keyboard(b'x' as u32, true), now);
                }
                "release" => h.requests.send(AgentRequest::Release { lease }).unwrap(),
                "expire" => now = h.base + LEASE_TIMEOUT,
                _ => {}
            }
            h.seat.service(&mut h.fake, now);
            match change {
                "page" => assert_eq!(h.fake.records, [poll.clone(), poll]),
                "takeover" => assert_eq!(h.fake.records, [poll, Rec::CancelRead, Rec::Human]),
                _ => assert_eq!(h.fake.records, [poll, Rec::CancelRead], "{change}"),
            }
        }
    }

    #[test]
    fn readall_stops_before_releasing_the_lease_or_injecting_takeover_input() {
        for takeover in [false, true] {
            let mut h = Harness::new();
            h.fake.app_id = Some("browser".into());
            let lease = h.acquire(h.base);
            h.act(
                lease,
                1,
                AgentAction::ReadAll {
                    part: 1,
                    automatic: None,
                },
            );
            h.seat.service(&mut h.fake, h.base);
            assert_eq!(h.fake.records, [Rec::Read]);
            if takeover {
                assert_eq!(
                    h.takeover(keyboard(b'x' as u32, true), h.base),
                    HumanEventDecision::Inject
                );
                assert_eq!(h.fake.records, [Rec::Read, Rec::CancelRead, Rec::Human]);
            } else {
                h.requests.send(AgentRequest::Release { lease }).unwrap();
                h.seat.service(&mut h.fake, h.base);
                assert_eq!(h.fake.records, [Rec::Read, Rec::CancelRead]);
            }
            assert_eq!(
                h.events.try_recv().unwrap(),
                AgentEvent::Result {
                    command: 1,
                    result: ActionResult::Preempted { partial: false }
                }
            );
        }
    }

    #[test]
    fn horizontal_wheel_steps_preserve_distance_and_vertical_steps_stay_smooth() {
        let steps = |dx, dy| {
            RunningAction::new(
                0,
                None,
                AgentAction::Scroll { x: 0, y: 0, dx, dy },
                0,
                (800, 600),
                Instant::now(),
            )
            .unwrap()
            .steps
            .into_iter()
            .filter_map(|step| match step.step {
                Step::Scroll { dx, dy } => Some((dx, dy)),
                _ => None,
            })
            .collect::<Vec<_>>()
        };
        assert_eq!(steps(0, 100), vec![(0.0, 100.0 / 3.0); 3]);
        for dx in [-32768, -6400, -121, -1, 1, 48, 120, 241, 5000] {
            let parts = steps(dx, 0);
            assert_eq!(parts.iter().map(|p| p.0).sum::<f64>(), dx as f64);
            assert!(parts.iter().all(|&(x, y)| y == 0.0
                && x.fract() == 0.0
                && x.signum() == (dx as f64).signum()
                && (1.0..=120.0).contains(&x.abs())));
        }
    }

    #[test]
    fn person_click_during_drag_releases_button_before_human_event() {
        let mut h = Harness::new();
        let t0 = h.base;
        let lease = h.acquire(t0);
        h.act(
            lease,
            1,
            AgentAction::Drag {
                from: (10, 10),
                to: (100, 100),
            },
        );
        h.seat.service(&mut h.fake, t0);
        assert_eq!(
            h.fake.records,
            vec![Rec::Render(false), Rec::Motion(10.0, 10.0)]
        );
        h.seat.service(&mut h.fake, t0 + Duration::from_millis(4));
        assert!(h.fake.records.contains(&Rec::Button(0, true)));

        let decision = h.takeover(mouse_button(), t0 + Duration::from_millis(9));
        assert_eq!(decision, HumanEventDecision::Inject);
        let release = h
            .fake
            .records
            .iter()
            .rposition(|rec| *rec == Rec::Button(0, false))
            .unwrap();
        let human = h
            .fake
            .records
            .iter()
            .rposition(|rec| *rec == Rec::Human)
            .unwrap();
        assert!(release < human);
        assert!(matches!(
            h.events.try_recv().unwrap(),
            AgentEvent::Result {
                command: 1,
                result: ActionResult::Preempted { partial: true }
            }
        ));
        assert!(matches!(
            h.events.try_recv().unwrap(),
            AgentEvent::Preempted {
                command: Some(1),
                escape: false
            }
        ));
        h.seat.after_human_event(&InputEventData {
            event_type: InputEvent::MouseButton,
            mouse_button: 0,
            button_pressed: false,
            ..Default::default()
        });
        h.requests
            .send(AgentRequest::Acquire {
                events: h.events_tx.clone(),
            })
            .unwrap();
        h.seat.service(&mut h.fake, t0 + Duration::from_millis(10));
        assert!(matches!(
            h.events.try_recv().unwrap(),
            AgentEvent::Acquired { .. }
        ));
    }

    #[test]
    fn key_press_during_typing_stops_between_characters() {
        let mut h = Harness::new();
        let t0 = h.base;
        let lease = h.acquire(t0);
        h.act(lease, 2, AgentAction::Type { text: "ab".into() });
        h.seat.service(&mut h.fake, t0);
        assert!(h.fake.records.contains(&Rec::Key(0x61, true)));
        assert!(!h.fake.records.contains(&Rec::Key(0x62, true)));

        h.takeover(keyboard(0x61, true), t0 + Duration::from_millis(1));
        h.seat.service(&mut h.fake, t0 + Duration::from_millis(100));
        assert!(!h.fake.records.contains(&Rec::Key(0x62, true)));
        assert!(matches!(
            h.events.try_recv().unwrap(),
            AgentEvent::Result {
                command: 2,
                result: ActionResult::Preempted { partial: true }
            }
        ));
        assert!(!h.fake.held_input());
    }

    #[test]
    fn keyboard_reset_does_not_interrupt_drag() {
        let mut h = Harness::new();
        let t0 = h.base;
        let lease = h.acquire(t0);
        h.act(
            lease,
            3,
            AgentAction::Drag {
                from: (10, 10),
                to: (100, 100),
            },
        );
        h.seat.service(&mut h.fake, t0);
        h.seat.service(&mut h.fake, t0 + Duration::from_millis(4));
        h.seat.service(&mut h.fake, t0 + Duration::from_millis(8));
        let reset = h.human_event(
            InputEventData {
                event_type: InputEvent::KeyboardReset,
                ..Default::default()
            },
            t0 + Duration::from_millis(9),
        );
        assert_eq!(
            h.seat
                .before_human_event(&mut h.fake, &reset, t0 + Duration::from_millis(9)),
            HumanEventDecision::Inject
        );
        h.seat.after_human_event(&reset);
        h.seat.service(&mut h.fake, t0 + Duration::from_millis(23));
        assert!(h
            .fake
            .records
            .iter()
            .any(|rec| matches!(rec, Rec::Motion(_, _))));
        assert!(h.fake.records.contains(&Rec::Button(0, true)));
        assert!(!h.fake.records.contains(&Rec::Button(0, false)));
    }

    #[test]
    fn paste_is_cancelled_as_soon_as_person_takes_over() {
        let mut h = Harness::new();
        let t0 = h.base;
        let lease = h.acquire(t0);
        h.act(lease, 4, AgentAction::Type { text: "é".into() });
        h.seat.service(&mut h.fake, t0);
        h.seat.service(&mut h.fake, t0 + Duration::from_millis(2));
        h.seat.service(&mut h.fake, t0 + Duration::from_millis(6));
        assert!(h
            .fake
            .records
            .iter()
            .any(|rec| matches!(rec, Rec::Paste(_, 2))));
        assert!(h.fake.paste_valids[0].load(Ordering::Acquire));

        h.takeover(mouse_button(), t0 + Duration::from_millis(7));
        assert!(!h.fake.paste_valids[0].load(Ordering::Acquire));
        assert!(matches!(
            h.events.try_recv().unwrap(),
            AgentEvent::Result {
                command: 4,
                result: ActionResult::Preempted { partial: true }
            }
        ));
    }

    #[test]
    fn paste_applied_and_timeout_finish_action() {
        for (message, expected_ok) in [(Some(ack("applied")), true), (None, false)] {
            let mut h = Harness::new();
            let t0 = h.base;
            let lease = h.acquire(t0);
            h.act(lease, 5, AgentAction::Type { text: "é".into() });
            h.seat.service(&mut h.fake, t0);
            h.seat.service(&mut h.fake, t0 + Duration::from_millis(2));
            h.seat.service(&mut h.fake, t0 + Duration::from_millis(6));
            if let Some(message) = message {
                h.fake.paste_replies[0].send(message).unwrap();
                h.seat.service(&mut h.fake, t0 + Duration::from_millis(7));
            } else {
                h.seat.service(
                    &mut h.fake,
                    t0 + AGENT_PASTE_TIMEOUT + Duration::from_millis(7),
                );
            }
            let result = h.events.try_recv().unwrap();
            if expected_ok {
                assert!(matches!(
                    result,
                    AgentEvent::Result {
                        command: 5,
                        result: ActionResult::Ok
                    }
                ));
            } else {
                assert!(matches!(
                    result,
                    AgentEvent::Result {
                        command: 5,
                        result: ActionResult::Rejected(_)
                    }
                ));
            }
        }
    }

    #[test]
    fn stale_and_rejected_inject_nothing() {
        let mut h = Harness::new();
        h.fake.staleness = Staleness::Changed;
        let t0 = h.base;
        let lease = h.acquire(t0);
        h.act(
            lease,
            6,
            AgentAction::Click {
                x: 1,
                y: 1,
                button: 0,
                count: 1,
                modifiers: Vec::new(),
                allow_line_change: false,
                confirmed_window: None,
            },
        );
        h.seat.service(&mut h.fake, t0);
        assert!(matches!(
            h.events.try_recv().unwrap(),
            AgentEvent::Result {
                command: 6,
                result: ActionResult::Stale
            }
        ));
        assert_eq!(h.fake.records, vec![Rec::Render(false)]);

        h.act(
            lease,
            7,
            AgentAction::Key {
                keysyms: vec![0xdead],
            },
        );
        h.seat.service(&mut h.fake, t0 + Duration::from_millis(1));
        assert!(matches!(
            h.events.try_recv().unwrap(),
            AgentEvent::Result {
                command: 7,
                result: ActionResult::Rejected(_)
            }
        ));
        assert_eq!(h.fake.records, vec![Rec::Render(false)]);
    }

    #[test]
    fn only_a_plain_retry_in_the_same_window_checks_the_surroundings() {
        for (button, count, modifiers, changed_focus, retry) in [
            (0, 1, vec![], false, true),
            (0, 1, vec![], true, false),
            (0, 2, vec![], false, false),
            (2, 1, vec![], false, false),
            (0, 1, vec![CTRL_L], false, false),
        ] {
            let mut h = Harness::new();
            let lease = h.acquire(h.base);
            h.fake.staleness = Staleness::Unknown;
            h.requests
                .send(AgentRequest::Act {
                    lease,
                    command: 1,
                    frame: 7,
                    focus: h.fake.scene.focused_window_key,
                    action: AgentAction::Click {
                        x: 5,
                        y: 5,
                        button,
                        count,
                        allow_line_change: true,
                        // Even an explicit confirmation cannot relax a modified click.
                        confirmed_window: (button != 0 || count != 1 || !modifiers.is_empty())
                            .then(|| ClickWindow::from(&h.fake.scene)),
                        modifiers,
                    },
                })
                .unwrap();
            if changed_focus {
                h.fake.scene.focused_window_key = Some(uuid::Uuid::new_v4());
            }
            h.seat.service(&mut h.fake, h.base);
            assert_eq!(h.fake.records, [Rec::Render(retry)]);
            assert_eq!(
                h.events.try_recv().unwrap(),
                AgentEvent::Result {
                    command: 1,
                    result: ActionResult::Stale
                }
            );
        }
    }

    #[test]
    fn confirmed_click_skips_pixels_but_waits_for_the_mouse_and_rechecks_the_window() {
        for change in [
            "none",
            "title",
            "window",
            "lost focus",
            "text focus",
            "dialog",
        ] {
            let mut h = Harness::new();
            let lease = h.acquire(h.base);
            h.fake.staleness = Staleness::Changed;
            let moving = h.base + Duration::from_millis(100);
            let event = InputEventData {
                event_type: InputEvent::MouseMove,
                ..Default::default()
            };
            assert_eq!(h.takeover(event, moving), HumanEventDecision::Inject);
            h.requests
                .send(AgentRequest::Act {
                    lease,
                    command: 1,
                    frame: 7,
                    focus: h.fake.scene.focused_window_key,
                    action: AgentAction::Click {
                        x: 5,
                        y: 5,
                        button: 0,
                        count: 1,
                        modifiers: vec![],
                        allow_line_change: false,
                        confirmed_window: Some((&h.fake.scene).into()),
                    },
                })
                .unwrap();
            h.seat
                .service(&mut h.fake, moving + Duration::from_millis(1));
            assert_eq!(h.fake.records, [Rec::Human]);
            match change {
                "title" => h.fake.scene.focused_window_title = Some("Another page".into()),
                "window" => h.fake.scene.focused_window_key = Some(uuid::Uuid::new_v4()),
                "lost focus" => h.fake.scene.focused_window_key = None,
                "text focus" => h.fake.scene.text_focus = TextFocus::Text,
                "dialog" => h.fake.scene.window_count += 1,
                _ => {}
            }
            h.seat.service(&mut h.fake, moving + YIELD_QUIET);
            h.seat
                .service(&mut h.fake, moving + YIELD_QUIET + CLICK_HOLD);
            let result = if change == "none" {
                assert_eq!(
                    h.fake.records,
                    [
                        Rec::Human,
                        Rec::Motion(5.0, 5.0),
                        Rec::Button(0, true),
                        Rec::Button(0, false),
                    ]
                );
                ActionResult::Ok
            } else {
                assert_eq!(h.fake.records, [Rec::Human], "{change}");
                ActionResult::Stale
            };
            assert_eq!(
                h.events.try_recv().unwrap(),
                AgentEvent::Result { command: 1, result }
            );
        }
    }

    #[test]
    fn focus_mismatch_is_stale_and_missing_focus_rejected() {
        let mut h = Harness::new();
        let t0 = h.base;
        let lease = h.acquire(t0);
        h.requests
            .send(AgentRequest::Act {
                lease,
                command: 8,
                frame: 7,
                focus: Some(uuid::Uuid::new_v4()),
                action: AgentAction::Key {
                    keysyms: vec![0x61],
                },
            })
            .unwrap();
        h.seat.service(&mut h.fake, t0);
        assert!(matches!(
            h.events.try_recv().unwrap(),
            AgentEvent::Result {
                command: 8,
                result: ActionResult::Stale
            }
        ));
        h.fake.scene.focused_window_key = None;
        h.act(
            lease,
            9,
            AgentAction::Key {
                keysyms: vec![0x61],
            },
        );
        h.seat.service(&mut h.fake, t0 + Duration::from_millis(1));
        assert!(matches!(
            h.events.try_recv().unwrap(),
            AgentEvent::Result {
                command: 9,
                result: ActionResult::Rejected(_)
            }
        ));
        assert!(h.fake.records.is_empty());
    }

    #[test]
    fn lease_expiry_resize_closed_channel_and_wrong_id_end_cleanly() {
        // Expiry releases input and prevents further steps.
        let mut h = Harness::new();
        let t0 = h.base;
        let lease = h.acquire(t0);
        h.act(
            lease,
            10,
            AgentAction::Key {
                keysyms: vec![0xffe3, 0x61],
            },
        );
        h.seat.service(&mut h.fake, t0);
        h.seat.service(&mut h.fake, t0 + Duration::from_millis(2));
        assert!(h.fake.records.contains(&Rec::Key(0xffe3, true)));
        h.seat.service(&mut h.fake, t0 + LEASE_TIMEOUT);
        assert!(h.fake.records.contains(&Rec::Key(0xffe3, false)));
        assert!(matches!(
            h.events.try_recv().unwrap(),
            AgentEvent::Result {
                result: ActionResult::Preempted { .. },
                ..
            }
        ));
        assert!(matches!(
            h.events.try_recv().unwrap(),
            AgentEvent::LeaseEnded {
                reason: LeaseEndReason::Expired
            }
        ));
        assert!(!h.fake.held_input());

        // Wrong ids are ignored.
        let lease = h.acquire(t0 + LEASE_TIMEOUT + Duration::from_millis(1));
        h.requests
            .send(AgentRequest::Release { lease: lease + 1 })
            .unwrap();
        h.seat
            .service(&mut h.fake, t0 + LEASE_TIMEOUT + Duration::from_millis(2));
        h.act(lease, 11, AgentAction::Move { x: 1, y: 1 });
        h.seat
            .service(&mut h.fake, t0 + LEASE_TIMEOUT + Duration::from_millis(3));
        let _ = h.events.try_recv().unwrap();

        // Resize ends the live lease.
        h.fake.size = (1024, 768);
        h.seat
            .service(&mut h.fake, t0 + LEASE_TIMEOUT + Duration::from_millis(4));
        assert!(matches!(
            h.events.try_recv().unwrap(),
            AgentEvent::LeaseEnded {
                reason: LeaseEndReason::Resized
            }
        ));

        // Closing the event channel ends a new lease.
        let old_tx = h.events_tx.clone();
        h.requests
            .send(AgentRequest::Acquire { events: old_tx })
            .unwrap();
        h.seat
            .service(&mut h.fake, t0 + LEASE_TIMEOUT + Duration::from_millis(5));
        let lease = match h.events.try_recv().unwrap() {
            AgentEvent::Acquired { lease } => lease,
            other => panic!("expected acquire, got {other:?}"),
        };
        h.act(
            lease,
            12,
            AgentAction::Key {
                keysyms: vec![0xffe3, 0x61],
            },
        );
        h.seat
            .service(&mut h.fake, t0 + LEASE_TIMEOUT + Duration::from_millis(6));
        h.seat
            .service(&mut h.fake, t0 + LEASE_TIMEOUT + Duration::from_millis(8));
        drop(h.events_tx.clone());
        let (replacement, replacement_rx) = mpsc::unbounded_channel();
        let old_events = std::mem::replace(&mut h.events, replacement_rx);
        drop(replacement);
        drop(old_events);
        h.seat
            .service(&mut h.fake, t0 + LEASE_TIMEOUT + Duration::from_millis(9));
        assert!(!h.fake.held_input());
    }

    #[test]
    fn escape_is_swallowed_once_twice_and_only_within_window() {
        let mut h = Harness::new();
        let t0 = h.base;
        let lease = h.acquire(t0);
        h.act(lease, 13, AgentAction::Move { x: 1, y: 1 });
        h.seat.service(&mut h.fake, t0);
        let _ = h.events.try_recv().unwrap();

        let press = keyboard(ESCAPE, true);
        assert_eq!(
            h.takeover(press, t0 + Duration::from_millis(1)),
            HumanEventDecision::Swallow
        );
        assert!(matches!(
            h.events.try_recv().unwrap(),
            AgentEvent::Preempted { escape: true, .. }
        ));
        assert_eq!(
            h.seat.before_human_event(
                &mut h.fake,
                &keyboard(ESCAPE, false),
                t0 + Duration::from_millis(2)
            ),
            HumanEventDecision::Swallow
        );
        assert_eq!(
            h.seat.before_human_event(
                &mut h.fake,
                &keyboard(ESCAPE, true),
                t0 + Duration::from_millis(3)
            ),
            HumanEventDecision::Swallow
        );
        assert_eq!(h.events.try_recv().unwrap(), AgentEvent::StopRequested);

        // A slower second Escape is ordinary input.
        let mut h = Harness::new();
        let t0 = h.base;
        let lease = h.acquire(t0);
        h.act(lease, 14, AgentAction::Move { x: 1, y: 1 });
        h.seat.service(&mut h.fake, t0);
        let _ = h.events.try_recv().unwrap();
        h.takeover(keyboard(ESCAPE, true), t0 + Duration::from_millis(1));
        let _ = h.events.try_recv().unwrap();
        h.seat.before_human_event(
            &mut h.fake,
            &keyboard(ESCAPE, false),
            t0 + Duration::from_millis(2),
        );
        h.seat
            .service(&mut h.fake, t0 + ESCAPE_WINDOW + Duration::from_millis(2));
        assert_eq!(
            h.seat.before_human_event(
                &mut h.fake,
                &keyboard(ESCAPE, true),
                t0 + ESCAPE_WINDOW + Duration::from_millis(3)
            ),
            HumanEventDecision::Inject
        );

        // Escape with no lease was never special.
        let mut h = Harness::new();
        assert_eq!(
            h.seat
                .before_human_event(&mut h.fake, &keyboard(ESCAPE, true), h.base),
            HumanEventDecision::Inject
        );
    }

    #[test]
    fn acquire_while_person_holds_button_is_busy() {
        let mut h = Harness::new();
        let event = h.human_event(mouse_button(), h.base);
        h.seat.after_human_event(&event);
        h.requests
            .send(AgentRequest::Acquire {
                events: h.events_tx.clone(),
            })
            .unwrap();
        h.seat
            .service(&mut h.fake, h.base + Duration::from_millis(1));
        assert_eq!(h.events.try_recv().unwrap(), AgentEvent::Busy);
    }

    #[test]
    fn action_interruptions_leave_nothing_pressed() {
        let actions = [
            AgentAction::Move { x: 5, y: 5 },
            AgentAction::Click {
                x: 5,
                y: 5,
                button: 0,
                count: 3,
                modifiers: vec![0xffe3],
                allow_line_change: false,
                confirmed_window: None,
            },
            AgentAction::Drag {
                from: (5, 5),
                to: (100, 100),
            },
            AgentAction::Scroll {
                x: 5,
                y: 5,
                dx: 240,
                dy: -120,
            },
            AgentAction::Key {
                keysyms: vec![0xffe3, 0x61],
            },
            AgentAction::ReplaceTab,
            AgentAction::Type { text: "Ab!".into() },
        ];
        for (action_index, action) in actions.into_iter().enumerate() {
            let step_count = planned_step_count(&action);
            for prefix in 0..step_count {
                let mut h = Harness::new();
                let t0 = h.base;
                let lease = h.acquire(t0);
                h.act(lease, 20, action.clone());
                if prefix > 0 {
                    h.seat.service(&mut h.fake, t0);
                    let mut done = 1;
                    while done < prefix {
                        let at = next_step_at(&h).unwrap_or_else(|| {
                            panic!("action {action_index} ended before prefix {prefix}")
                        });
                        h.seat.service(&mut h.fake, at);
                        done += 1;
                    }
                }
                h.takeover(mouse_button(), t0 + Duration::from_secs(1));
                h.seat.service(&mut h.fake, t0 + Duration::from_secs(2));
                assert!(
                    !h.fake.held_input(),
                    "action {action_index} prefix {prefix}: {:?}",
                    h.fake.records
                );
            }
        }
    }

    #[test]
    fn keyboard_input_refreshes_the_observers_busy_cells() {
        for action in [
            AgentAction::Key {
                keysyms: vec![0xff0d],
            },
            AgentAction::Type { text: "x".into() },
        ] {
            let mut h = Harness::new();
            let lease = h.acquire(h.base);
            let observer = h.seat.observer.clone();
            let updates = observer.subscribe();
            let start = h.base;
            let at = |ms| start + Duration::from_millis(ms);
            let push = |generation, ms, header, field| {
                let mut pixels = vec![0; 96 * 60 * 4];
                pixels[..96 * 4].fill(header);
                pixels[96 * 4..97 * 4].fill(field);
                observer.push(pixels, 96, 60, 1.0, Default::default(), at(ms));
                observer.wait_processed(generation);
                updates.borrow().clone()
            };
            push(1, 0, 0, 0);
            push(2, 100, 255, 0);
            push(3, 1500, 0, 0);
            push(4, 2900, 255, 0);
            h.act(lease, 1, action);
            h.seat.service(&mut h.fake, at(3000));
            let header = push(5, 4300, 0, 0);
            assert_eq!(header.last_change_at, Some(at(4300)));
            assert_eq!(header.last_click_reaction_at, Some(at(2900)));
            let field = push(6, 4400, 0, 255);
            assert_eq!(field.last_click_reaction_at, Some(at(4400)));
            assert_eq!(field.last_click_effect_at, Some(at(2900)));
        }
    }

    #[test]
    fn replace_tab_sends_each_combination_in_order() {
        let mut h = Harness::new();
        let t0 = h.base;
        let lease = h.acquire(t0);
        h.act(lease, 30, AgentAction::ReplaceTab);
        for ms in 0..=250 {
            h.seat.service(&mut h.fake, t0 + Duration::from_millis(ms));
        }
        let keys = h
            .fake
            .records
            .iter()
            .filter_map(|record| match record {
                Rec::Key(keysym, pressed) => Some((*keysym, *pressed)),
                _ => None,
            })
            .collect::<Vec<_>>();
        let combo = |key| [(CTRL_L, true), (key, true), (key, false), (CTRL_L, false)];
        assert_eq!(keys, [combo(KEY_T), combo(PAGE_UP), combo(KEY_W)].concat());
        assert!(!h.fake.held_input());
    }

    #[test]
    fn renew_extends_lease() {
        let mut h = Harness::new();
        let t0 = h.base;
        let lease = h.acquire(t0);
        h.requests.send(AgentRequest::Renew { lease }).unwrap();
        h.seat.service(&mut h.fake, t0 + Duration::from_secs(5));
        assert_eq!(h.events.try_recv().unwrap(), AgentEvent::Renewed { lease });
        h.seat
            .service(&mut h.fake, t0 + LEASE_TIMEOUT + Duration::from_millis(1));
        h.requests
            .send(AgentRequest::Acquire {
                events: h.events_tx.clone(),
            })
            .unwrap();
        h.seat
            .service(&mut h.fake, t0 + LEASE_TIMEOUT + Duration::from_millis(2));
        assert_eq!(h.events.try_recv().unwrap(), AgentEvent::Busy);
        h.seat
            .service(&mut h.fake, t0 + Duration::from_secs(5) + LEASE_TIMEOUT);
        assert!(matches!(
            h.events.try_recv().unwrap(),
            AgentEvent::LeaseEnded {
                reason: LeaseEndReason::Expired
            }
        ));
    }

    #[test]
    fn yield_input_delays_action_and_drag_motion_is_suppressed() {
        let mut h = Harness::new();
        let t0 = h.base;
        let lease = h.acquire(t0);
        let motion = InputEventData {
            event_type: InputEvent::MouseMove,
            button_mask: 0,
            ..Default::default()
        };
        let yield_event = h.human_event(motion.clone(), t0 + Duration::from_millis(100));
        assert_eq!(
            h.seat
                .before_human_event(&mut h.fake, &yield_event, t0 + Duration::from_millis(100)),
            HumanEventDecision::Inject
        );
        h.seat.after_human_event(&yield_event);
        h.act(lease, 40, AgentAction::Move { x: 5, y: 5 });
        h.seat.service(&mut h.fake, t0 + Duration::from_millis(101));
        assert!(h.fake.records.is_empty());
        h.seat.service(&mut h.fake, t0 + Duration::from_millis(899));
        assert!(h.fake.records.is_empty());
        h.seat.service(&mut h.fake, t0 + Duration::from_millis(900));
        assert_eq!(h.fake.records, vec![Rec::Motion(5.0, 5.0)]);
        let _ = h.events.try_recv().unwrap();

        h.act(
            lease,
            41,
            AgentAction::Drag {
                from: (5, 5),
                to: (100, 100),
            },
        );
        h.seat.service(&mut h.fake, t0 + Duration::from_millis(901));
        h.seat.service(&mut h.fake, t0 + Duration::from_millis(905));
        h.seat.service(&mut h.fake, t0 + Duration::from_millis(909));
        assert!(h.fake.records.contains(&Rec::Button(0, true)));
        let motion = h.human_event(motion, t0 + Duration::from_millis(910));
        assert_eq!(
            h.seat
                .before_human_event(&mut h.fake, &motion, t0 + Duration::from_millis(910)),
            HumanEventDecision::Suppress
        );
        h.seat.service(&mut h.fake, t0 + Duration::from_millis(920));
        assert!(h.fake.records.contains(&Rec::Button(0, true)));
    }

    #[test]
    fn keyboard_reset_keeps_agent_modifier_and_forgets_person_key() {
        let mut h = Harness::new();
        let t0 = h.base;
        let lease = h.acquire(t0);
        h.act(
            lease,
            43,
            AgentAction::Key {
                keysyms: vec![0xffe3, 0x61],
            },
        );
        h.seat.service(&mut h.fake, t0);
        assert_eq!(h.fake.records, vec![Rec::Key(0xffe3, true)]);
        h.seat.human_keys.insert(38, 0x61);
        assert!(h.seat.agent_holds_key(37));
        assert!(!h.seat.agent_holds_key(38));
        let reset = InputEventData {
            event_type: InputEvent::KeyboardReset,
            ..Default::default()
        };
        h.seat
            .before_human_event(&mut h.fake, &reset, t0 + Duration::from_millis(2));
        h.seat.after_human_event(&reset);
        assert!(h.seat.agent_holds_key(37));
        assert!(h.seat.human_keys.is_empty());
        assert!(h.fake.records.contains(&Rec::Key(0xffe3, true)));
        assert!(!h.fake.records.contains(&Rec::Key(0xffe3, false)));
    }

    #[test]
    fn motion_button_mask_edge_ends_lease_even_when_marked_yield() {
        let mut h = Harness::new();
        let t0 = h.base;
        let first = h.human_event(
            InputEventData {
                event_type: InputEvent::MouseMove,
                button_mask: 1,
                ..Default::default()
            },
            t0,
        );
        h.seat.after_human_event(&first);
        h.seat.after_human_event(&InputEventData {
            event_type: InputEvent::KeyboardReset,
            ..Default::default()
        });
        let lease = h.acquire(t0 + Duration::from_millis(1));
        h.act(lease, 42, AgentAction::Move { x: 5, y: 5 });
        let repeated = h.human_event(
            InputEventData {
                event_type: InputEvent::MouseMove,
                button_mask: 1,
                ..Default::default()
            },
            t0 + Duration::from_millis(2),
        );
        assert!(!repeated.human_takeover);
        assert_eq!(
            h.seat
                .before_human_event(&mut h.fake, &repeated, t0 + Duration::from_millis(2)),
            HumanEventDecision::Inject
        );
        assert!(matches!(
            h.events.try_recv().unwrap(),
            AgentEvent::Preempted {
                command: None,
                escape: false
            }
        ));
    }

    #[test]
    fn type_uses_commit_then_keys_then_terminal_paste_shortcut() {
        let mut h = Harness::new();
        h.fake.commit_enabled = true;
        let t0 = h.base;
        let lease = h.acquire(t0);
        h.act(
            lease,
            30,
            AgentAction::Type {
                text: "hello".into(),
            },
        );
        h.seat.service(&mut h.fake, t0);
        assert_eq!(h.fake.records, vec![Rec::Commit(5)]);
        assert!(matches!(
            h.events.try_recv().unwrap(),
            AgentEvent::Result {
                command: 30,
                result: ActionResult::Ok
            }
        ));

        h.fake.commit_enabled = false;
        h.fake.app_id = Some("org.gnome.Terminal".into());
        h.act(lease, 31, AgentAction::Type { text: "é".into() });
        h.seat.service(&mut h.fake, t0 + Duration::from_millis(10));
        h.seat.service(&mut h.fake, t0 + Duration::from_millis(12));
        h.seat.service(&mut h.fake, t0 + Duration::from_millis(16));
        assert!(h
            .fake
            .records
            .contains(&Rec::Paste(Shortcut::CtrlShiftV, 2)));
    }

    #[test]
    fn passing_mouse_cannot_move_the_pointer_between_check_and_click() {
        let mut h = Harness::new();
        let t0 = h.base;
        let lease = h.acquire(t0);
        h.act(
            lease,
            50,
            AgentAction::Click {
                x: 5,
                y: 5,
                button: 0,
                count: 1,
                modifiers: Vec::new(),
                allow_line_change: false,
                confirmed_window: None,
            },
        );
        h.seat.service(&mut h.fake, t0);
        assert_eq!(
            h.fake.records,
            vec![
                Rec::Render(false),
                Rec::Motion(5.0, 5.0),
                Rec::Button(0, true)
            ]
        );
        let passing = InputEventData {
            event_type: InputEvent::MouseMove,
            mouse_x: 300,
            ..Default::default()
        };
        assert_eq!(
            h.takeover(passing.clone(), t0 + Duration::from_millis(5)),
            HumanEventDecision::Suppress
        );
        h.seat.service(&mut h.fake, t0 + Duration::from_millis(50));
        assert!(h.fake.records.contains(&Rec::Button(0, false)));
        assert_eq!(
            h.takeover(passing, t0 + Duration::from_millis(51)),
            HumanEventDecision::Inject
        );
    }

    #[test]
    fn takeover_marked_before_the_lease_but_seen_after_it_still_wins() {
        let mut h = Harness::new();
        let t0 = h.base;
        let queued = h.human_event(mouse_button(), t0);
        h.acquire(t0);
        h.seat.before_human_event(&mut h.fake, &queued, t0);
        assert!(h.seat.lease.is_none());
        assert!(matches!(
            h.events.try_recv().unwrap(),
            AgentEvent::Preempted { escape: false, .. }
        ));
    }

    #[test]
    fn no_new_lease_while_a_takeover_is_still_queued() {
        let mut h = Harness::new();
        let t0 = h.base;
        h.acquire(t0);
        let queued = h.human_event(keyboard(ESCAPE, true), t0);
        h.seat.service(&mut h.fake, t0);
        h.requests
            .send(AgentRequest::Acquire {
                events: h.events_tx.clone(),
            })
            .unwrap();
        h.seat.service(&mut h.fake, t0);
        assert_eq!(h.events.try_recv().unwrap(), AgentEvent::Busy);
        assert_eq!(
            h.seat.before_human_event(&mut h.fake, &queued, t0),
            HumanEventDecision::Swallow
        );
        assert!(matches!(
            h.events.try_recv().unwrap(),
            AgentEvent::Preempted { escape: true, .. }
        ));
    }

    #[test]
    fn typing_stops_when_another_window_takes_the_focus() {
        let mut h = Harness::new();
        let t0 = h.base;
        let lease = h.acquire(t0);
        h.act(lease, 51, AgentAction::Type { text: "ab".into() });
        h.seat.service(&mut h.fake, t0);
        assert!(h.fake.records.contains(&Rec::Key(0x61, true)));
        h.fake.scene.focused_window_key = Some(uuid::Uuid::new_v4());
        h.seat.service(&mut h.fake, t0 + Duration::from_millis(100));
        assert!(!h.fake.records.contains(&Rec::Key(0x62, true)));
        assert_eq!(
            h.events.try_recv().unwrap(),
            AgentEvent::Result {
                command: 51,
                result: ActionResult::Rejected("focus_changed".into())
            }
        );
    }

    #[test]
    fn caps_lock_sends_text_by_paste_instead_of_swapping_its_case() {
        let mut h = Harness::new();
        h.fake.caps_lock = true;
        let t0 = h.base;
        let lease = h.acquire(t0);
        h.act(lease, 52, AgentAction::Type { text: "ab".into() });
        for ms in [0, 2, 6] {
            h.seat.service(&mut h.fake, t0 + Duration::from_millis(ms));
        }
        assert_eq!(
            h.fake.records,
            vec![Rec::Commit(2), Rec::Paste(Shortcut::CtrlV, 2)]
        );
    }

    #[test]
    fn a_second_action_is_refused_under_its_own_number() {
        let mut h = Harness::new();
        let t0 = h.base;
        let lease = h.acquire(t0);
        let drag = AgentAction::Drag {
            from: (1, 1),
            to: (50, 50),
        };
        h.act(lease, 53, drag.clone());
        h.act(lease, 54, drag);
        h.seat.service(&mut h.fake, t0);
        assert_eq!(
            h.events.try_recv().unwrap(),
            AgentEvent::Result {
                command: 54,
                result: ActionResult::Rejected("busy".into())
            }
        );
    }

    #[test]
    fn lost_escape_release_does_not_swallow_later_escapes() {
        let mut h = Harness::new();
        let t0 = h.base;
        h.acquire(t0);
        h.takeover(keyboard(ESCAPE, true), t0);
        h.takeover(
            InputEventData {
                event_type: InputEvent::KeyboardReset,
                ..Default::default()
            },
            t0 + Duration::from_millis(5),
        );
        assert_eq!(
            h.takeover(keyboard(ESCAPE, true), t0 + Duration::from_secs(5)),
            HumanEventDecision::Inject
        );
    }

    #[test]
    fn a_sharp_picture_waits_for_free_hands_and_holds_the_next_input() {
        let mut h = Harness::new();
        let lease = h.acquire(h.base);
        let ask = |h: &mut Harness, lease, now| {
            let request = SharpRequest {
                frame: 7,
                region: super::super::observer::NormalizedRect {
                    x1: 0,
                    y1: 0,
                    x2: 100,
                    y2: 100,
                },
                reply: tokio::sync::oneshot::channel().0,
            };
            h.requests
                .send(AgentRequest::Sharp { lease, request })
                .unwrap();
            h.seat.service(&mut h.fake, now);
            h.fake.sharp.is_some()
        };
        let at = |ms| h.base + Duration::from_millis(ms);
        let times = [0, 20, 40, 60, 500, 600, 700].map(at);
        assert!(!ask(&mut h, lease + 1, times[0]));
        // A person holds a key.
        h.seat.human_keys.insert(30, 0x61);
        assert!(!ask(&mut h, lease, times[0]));
        h.seat.human_keys.clear();
        assert!(ask(&mut h, lease, times[1]));

        // The click starts when the window is normal again and keeps its rhythm.
        let click = AgentAction::Click {
            x: 20,
            y: 30,
            button: 0,
            count: 1,
            modifiers: vec![],
            allow_line_change: false,
            confirmed_window: None,
        };
        h.act(lease, 1, click);
        h.seat.service(&mut h.fake, times[2]);
        h.seat.service(&mut h.fake, times[4]);
        assert_eq!(h.fake.records, [Rec::Sharp]);
        h.fake.sharp = None;
        h.seat.service(&mut h.fake, times[4] + STEP_GAP);
        assert!(h.fake.records.contains(&Rec::Render(false)));
        assert!(!ask(&mut h, lease, times[4] + STEP_GAP), "during an action");
        assert!(!h.fake.records.contains(&Rec::Button(0, false)));
        for ms in 505..560 {
            h.seat
                .service(&mut h.fake, h.base + Duration::from_millis(ms));
        }
        assert!(h.fake.records.contains(&Rec::Button(0, false)));

        // A takeover ends it at once.
        assert!(ask(&mut h, lease, times[5]));
        h.takeover(mouse_button(), times[6]);
        assert!(h.fake.records.contains(&Rec::CancelSharp));
        assert!(!ask(&mut h, lease, times[6]));
    }
}
