//! Shared state for ivnc
//!
//! Manages shared configuration and WebRTC sessions.

use crate::audio::AudioPacket;
use crate::compositor::agent_seat::AgentRequest;
use crate::config::ui::UiConfig;
use crate::config::Config;
use crate::input::{human::HumanInput, InputEventData};
use crate::proxy_panel::ProxyPanelManager;
use crate::runtime_settings::RuntimeSettings;
use crate::webrtc::media_track::{self, VideoFrame, VideoPlan, VideoSender};
use crate::webrtc::pacing::VideoRate;
use base64::Engine;
use log::{info, warn};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;
use tokio::sync::{OwnedSemaphorePermit, RwLock, Semaphore};

/// Connection information for a WebRTC session
#[derive(Debug)]
pub struct ConnectionInfo {
    pub id: String,
    pub peer_ip: String,
    pub connected_at: i64,
    pub connection_type: String,
    pub client_info: Option<Value>,
    pub client_visible: bool,
    pub client_focused: bool,
    pub client_preview: bool,
    pub video: Option<VideoSender>,
    input_needs_reset: bool,
    pub last_client_input_ms: u64,
    pub last_client_focus_ms: u64,
    pub last_client_hidden_ms: u64,
    pub last_client_heartbeat_ms: u64,
    pub last_client_wakeup_ms: u64,
    pub shutdown_tx: Option<tokio::sync::oneshot::Sender<()>>,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct ClientViewerSummary {
    pub has_connections: bool,
    pub has_active_viewer: bool,
    pub all_clients_inactive: bool,
    pub has_recent_client_wakeup: bool,
}

#[derive(Debug, Deserialize)]
struct ClientActivityReport {
    visible: Option<bool>,
    focused: Option<bool>,
    preview: Option<bool>,
    input: Option<bool>,
    #[allow(dead_code)]
    event: Option<String>,
}

/// How long a session may stay unable to accept media before it is disconnected.
const CONGESTION_LIMIT: std::time::Duration = std::time::Duration::from_secs(10);

/// A per-session queue. Brief congestion drops items; sustained congestion ends
/// the session instead of buffering without bound.
pub struct Subscriber<T> {
    tx: mpsc::Sender<T>,
    congested_since: Option<std::time::Instant>,
}
impl<T> Subscriber<T> {
    fn new(tx: mpsc::Sender<T>) -> Self {
        Self {
            tx,
            congested_since: None,
        }
    }
}

// Clipboard chunks must enter a subscriber queue as a complete batch. Media
// queues can drop frames; a missing clipboard chunk corrupts the whole selection.
const TEXT_QUEUE_BYTES: usize = 32 * 1024 * 1024;
pub struct TextDelivery {
    pub messages: Arc<[String]>,
    _budget: tokio::sync::OwnedSemaphorePermit,
}
struct TextSubscriber {
    tx: mpsc::Sender<TextDelivery>,
    budget: Arc<tokio::sync::Semaphore>,
}

/// Delivers an item to every subscriber; returns whether any recovered from congestion.
fn deliver<T: Clone>(subs: &mut Vec<Subscriber<T>>, item: &T) -> bool {
    let mut recovered = false;
    subs.retain_mut(|sub| match sub.tx.try_send(item.clone()) {
        Ok(()) => {
            recovered |= sub.congested_since.take().is_some();
            true
        }
        Err(mpsc::error::TrySendError::Closed(_)) => false,
        Err(mpsc::error::TrySendError::Full(_)) => {
            sub.congested_since
                .get_or_insert_with(std::time::Instant::now)
                .elapsed()
                < CONGESTION_LIMIT
        }
    });
    recovered
}

/// An application streamed in its own taskbar tab rather than as a desktop window.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct StreamApp {
    pub id: String,
    pub name: String,
    pub name_revision: u64,
    pub can_rename: bool,
    /// "shared": a local application in its own runtime; "remote": an application of another instance.
    pub kind: &'static str,
    pub status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon_version: Option<String>,
    pub preview_supported: bool,
    #[serde(skip_serializing_if = "is_zero")]
    pub unread: u32,
}

fn is_zero(value: &u32) -> bool {
    *value == 0
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskbarAppName {
    pub name: String,
    pub name_revision: u64,
    pub can_rename: bool,
}

/// The taskbar message body: desktop windows and application tabs.
pub fn taskbar_json(
    windows: Vec<Value>,
    snapshot: &TaskbarApps,
    window_seen: Option<bool>,
) -> String {
    let mut data = json!({ "windows": windows, "apps": snapshot.apps,
        "ordered_ids": snapshot.order.ordered_ids, "order_revision": snapshot.order.order_revision });
    if let Some(seen) = window_seen {
        data["window_seen"] = Value::Bool(seen);
    }
    data.to_string()
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TaskbarApps {
    pub apps: Vec<StreamApp>,
    pub order: crate::apps::store::AppOrder,
    pub window_apps: BTreeMap<i32, String>,
    pub names: BTreeMap<String, TaskbarAppName>,
}

/// Shared state for the application
#[derive(Clone)]
pub struct SharedState {
    pub(crate) downloads: Arc<super::downloads::Watch>,
    pub media_router: Arc<crate::remote::media::MediaRouter>,
    pub app_views: Arc<crate::remote::gateway::Views>,

    /// Applications shown as their own taskbar tabs, kept current by the apps
    /// manager so that the compositor never queries it.
    taskbar_apps: Arc<Mutex<TaskbarApps>>,
    window_pids: Arc<Mutex<HashSet<i32>>>,
    /// Bumped whenever the taskbar app/order/identity snapshot changes.
    pub apps_generation: Arc<AtomicU64>,
    /// Configuration
    pub config: Arc<Config>,

    /// Input event sender
    pub input_sender: mpsc::UnboundedSender<InputEventData>,

    /// Agent requests are serviced only on the compositor thread.
    pub agent_sender: mpsc::UnboundedSender<AgentRequest>,
    agent_receiver: Arc<Mutex<Option<mpsc::UnboundedReceiver<AgentRequest>>>>,

    /// When a person last touched this desktop, across all browser sessions.
    pub human_input: Arc<HumanInput>,

    /// Independent desktop and encoded-frame geometry.
    pub display: Arc<crate::display::DisplayController>,

    /// H.264 receive levels of pending and connected sessions. A shared stream
    /// must respect the least capable receiver until that session is dropped.
    video_receive_levels: Arc<Mutex<BTreeMap<String, u8>>>,

    /// Clipboard content (base64 text)
    pub clipboard: Arc<Mutex<Option<String>>>,

    /// Request keyframe flag (for WebRTC)
    pub force_keyframe: Arc<AtomicBool>,

    /// Runtime stats
    pub stats: Arc<Mutex<RuntimeStats>>,

    /// Current compositor/encoder render state.
    render_state: Arc<AtomicU64>,

    /// Toolbar hover thumbnails waiting for the compositor loop.
    pub window_previews: Arc<super::window_preview::WindowPreviewQueue>,

    /// Rendered desktop observation, inactive unless a guard is held.
    pub observer: Arc<crate::compositor::observer::Observer>,

    /// UI configuration
    pub ui_config: Arc<UiConfig>,

    /// Server start time
    pub start_time: std::time::Instant,

    /// WebRTC session count
    pub webrtc_session_count: Arc<AtomicU64>,

    /// Bumped each time a DataChannel opens (used to trigger taskbar resend)
    pub datachannel_open_count: Arc<AtomicU64>,

    /// Runtime settings updated from client
    pub runtime_settings: Arc<RuntimeSettings>,

    /// Last received WebRTC stats (raw JSON)
    pub last_webrtc_stats_video: Arc<Mutex<Option<String>>>,
    pub last_webrtc_stats_audio: Arc<Mutex<Option<String>>>,

    pub video_rate: Arc<Mutex<VideoRate>>,
    /// Per-session mpsc senders for audio
    pub audio_subscribers: Arc<Mutex<Vec<Subscriber<AudioPacket>>>>,
    /// Per-session mpsc senders for text
    text_subscribers: Arc<Mutex<Vec<TextSubscriber>>>,

    /// Browser sessions, compatible Basic credentials and live revocation.
    pub auth: Arc<super::auth::AuthStore>,
    pub terminals: Arc<crate::terminal::Registry>,
    pub uploads: Arc<Mutex<crate::file_upload::UploadRegistry>>,

    /// Cached latest taskbar JSON for the window list
    pub last_taskbar_json: Arc<Mutex<Option<String>>>,

    /// Active WebRTC connections
    pub connections: Arc<Mutex<HashMap<String, ConnectionInfo>>>,

    /// Current IPv4 address
    pub ipv4_address: Arc<RwLock<String>>,

    /// Built-in miao proxy panel process manager
    pub proxy_panel: Arc<ProxyPanelManager>,

    /// Managed-apps manager, attached after construction (apps subsystem is
    /// built later in startup than SharedState).
    apps_state: std::sync::OnceLock<Arc<crate::apps::api::AppsState>>,

    /// Agent settings storage, opened only when the enabled feature is first used.
    agent_store: Arc<Mutex<Option<Arc<crate::agent::store::AgentStore>>>>,

    /// One agent task service in the manager process, opened lazily with its store.
    agent_service: Arc<Mutex<Option<Arc<crate::agent::service::AgentService>>>>,

    /// One model test at a time for this instance.
    agent_test_permits: Arc<Semaphore>,

    pub(super) upgrade_lock: Arc<tokio::sync::Mutex<()>>,

    /// Main loop shutdown flag, attached after the compositor loop creates it.
    shutdown_flag: std::sync::OnceLock<Arc<AtomicBool>>,
}

impl std::fmt::Debug for SharedState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SharedState")
            .field("config", &self.config)
            .field("display_size", &self.display_size())
            .field("webrtc_sessions", &self.webrtc_sessions())
            .finish()
    }
}

impl SharedState {
    /// Create a new shared state
    pub fn new(
        config: Config,
        ui_config: UiConfig,
        input_sender: mpsc::UnboundedSender<InputEventData>,
        runtime_settings: Arc<RuntimeSettings>,
        proxy_ip: Option<std::net::IpAddr>,
        proxy_autostart: Option<bool>,
    ) -> Self {
        let (initial_desktop, locked) = crate::display::initial_desktop(&config, &ui_config)
            .expect("validated desktop dimensions");
        let proxy_panel = Arc::new(ProxyPanelManager::new(
            config.ui_features.proxy_enabled,
            proxy_ip,
            proxy_autostart,
        ));
        let (agent_sender, agent_receiver) = mpsc::unbounded_channel();

        Self {
            auth: Arc::new(super::auth::AuthStore::new(&config.http)),
            terminals: Arc::default(),
            uploads: Arc::default(),
            media_router: Arc::new(crate::remote::media::MediaRouter::default()),
            downloads: Arc::default(),
            app_views: Arc::new(crate::remote::gateway::Views::default()),
            taskbar_apps: Arc::new(Mutex::new(TaskbarApps::default())),
            window_pids: Arc::new(Mutex::new(HashSet::new())),
            apps_generation: Arc::new(AtomicU64::new(0)),
            config: Arc::new(config),
            ui_config: Arc::new(ui_config),
            input_sender,
            agent_sender,
            agent_receiver: Arc::new(Mutex::new(Some(agent_receiver))),
            human_input: Arc::new(HumanInput::new(std::time::Instant::now())),
            display: Arc::new(crate::display::DisplayController::new(
                initial_desktop,
                locked,
            )),
            video_receive_levels: Arc::new(Mutex::new(BTreeMap::new())),
            clipboard: Arc::new(Mutex::new(None)),
            force_keyframe: Arc::new(AtomicBool::new(false)),
            stats: Arc::new(Mutex::new(RuntimeStats::default())),
            render_state: Arc::new(AtomicU64::new(RenderState::Active as u64)),
            window_previews: Arc::default(),
            observer: Arc::new(crate::compositor::observer::Observer::new()),
            start_time: std::time::Instant::now(),
            webrtc_session_count: Arc::new(AtomicU64::new(0)),
            datachannel_open_count: Arc::new(AtomicU64::new(0)),
            runtime_settings,
            last_webrtc_stats_video: Arc::new(Mutex::new(None)),
            last_webrtc_stats_audio: Arc::new(Mutex::new(None)),
            video_rate: Arc::default(),
            audio_subscribers: Arc::new(Mutex::new(Vec::new())),
            text_subscribers: Arc::new(Mutex::new(Vec::new())),
            last_taskbar_json: Arc::new(Mutex::new(None)),
            connections: Arc::new(Mutex::new(HashMap::new())),
            ipv4_address: Arc::new(RwLock::new(String::new())),
            proxy_panel,
            apps_state: std::sync::OnceLock::new(),
            agent_store: Arc::new(Mutex::new(None)),
            agent_service: Arc::new(Mutex::new(None)),
            agent_test_permits: Arc::new(Semaphore::new(1)),
            upgrade_lock: Arc::default(),
            shutdown_flag: std::sync::OnceLock::new(),
        }
    }

    pub fn take_agent_receiver(&self) -> Option<mpsc::UnboundedReceiver<AgentRequest>> {
        debug_assert!(!self.agent_sender.is_closed());
        self.agent_receiver.lock().unwrap().take()
    }

    /// Publishes one consistent app/order/identity snapshot; unchanged snapshots do not resend.
    pub fn set_taskbar_apps(&self, snapshot: TaskbarApps) {
        let mut current = self.taskbar_apps.lock().unwrap();
        if *current != snapshot {
            *current = snapshot;
            self.apps_generation.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub fn taskbar_apps(&self) -> TaskbarApps {
        self.taskbar_apps.lock().unwrap().clone()
    }

    pub fn window_pids(&self) -> HashSet<i32> {
        self.window_pids.lock().unwrap().clone()
    }

    pub fn set_window_pids(&self, pids: HashSet<i32>) {
        let mut current = self.window_pids.lock().unwrap();
        if *current != pids {
            *current = pids;
            if let Some(apps) = self.apps_state.get() {
                apps.refresh_window_apps();
            }
        }
    }

    /// Attach the apps manager once it has been constructed during startup.
    pub fn set_apps_state(&self, apps: Arc<crate::apps::api::AppsState>) {
        let _ = self.apps_state.set(apps);
    }

    /// The apps manager, if it has been attached.
    pub fn apps_state(&self) -> Option<&Arc<crate::apps::api::AppsState>> {
        self.apps_state.get()
    }

    pub fn agent_store(&self) -> Result<Arc<crate::agent::store::AgentStore>, String> {
        if !self.config.agent.enabled || crate::remote::worker::is_worker() {
            return Err("agent is disabled".to_string());
        }
        self.app_memory_store(true)?
            .ok_or_else(|| "Cannot open agent storage".into())
    }

    // App management, including deletion, also works with the agent switched off.
    pub(crate) fn app_memory_store(
        &self,
        create: bool,
    ) -> Result<Option<Arc<crate::agent::store::AgentStore>>, String> {
        let mut current = self.agent_store.lock().unwrap();
        if let Some(store) = current.as_ref() {
            return Ok(Some(Arc::clone(store)));
        }
        if !create
            && !crate::paths::ivnc_home()
                .join("agent.db")
                .try_exists()
                .map_err(|e| e.to_string())?
        {
            return Ok(None);
        }
        let store = Arc::new(crate::agent::store::AgentStore::open()?);
        *current = Some(Arc::clone(&store));
        Ok(Some(store))
    }

    pub fn try_acquire_agent_test(&self) -> Option<OwnedSemaphorePermit> {
        Arc::clone(&self.agent_test_permits)
            .try_acquire_owned()
            .ok()
    }

    pub fn agent_service(&self) -> Result<Arc<crate::agent::service::AgentService>, String> {
        if !self.config.agent.enabled || crate::remote::worker::is_worker() {
            return Err("agent is disabled".to_string());
        }
        let mut current = self.agent_service.lock().unwrap();
        if let Some(service) = current.as_ref() {
            return Ok(Arc::clone(service));
        }
        let store = self.agent_store()?;
        let service = Arc::new(crate::agent::service::AgentService::new(
            store,
            self.apps_state().cloned(),
            self.agent_sender.clone(),
            Arc::clone(&self.observer),
        ));
        *current = Some(Arc::clone(&service));
        Ok(service)
    }

    #[cfg(test)]
    pub fn set_agent_store(&self, store: Arc<crate::agent::store::AgentStore>) {
        *self.agent_store.lock().unwrap() = Some(store);
    }

    #[cfg(test)]
    pub fn set_agent_service(&self, service: Arc<crate::agent::service::AgentService>) {
        *self.agent_service.lock().unwrap() = Some(service);
    }

    pub fn set_shutdown_flag(&self, running: Arc<AtomicBool>) {
        let _ = self.shutdown_flag.set(running);
    }

    pub fn request_shutdown(&self) -> bool {
        if let Some(running) = self.shutdown_flag.get() {
            if let Some(apps) = self.apps_state() {
                apps.begin_shutdown();
            }
            self.uploads.lock().unwrap().shutdown();
            running.store(false, Ordering::SeqCst);
            true
        } else {
            false
        }
    }

    pub fn has_shutdown_flag(&self) -> bool {
        self.shutdown_flag.get().is_some()
    }

    pub fn update_webrtc_stats(&self, kind: &str, payload: &str) {
        match kind {
            "video" => {
                let mut last = self.last_webrtc_stats_video.lock().unwrap();
                *last = Some(payload.to_string());
            }
            "audio" => {
                let mut last = self.last_webrtc_stats_audio.lock().unwrap();
                *last = Some(payload.to_string());
            }
            _ => {}
        }
    }

    pub fn handle_command_message(&self, message: &str) -> bool {
        if !message.starts_with("cmd,") {
            return false;
        }
        if !self.config.input.enable_commands {
            warn!("Command execution disabled; ignoring cmd request");
            return true;
        }
        let cmd = message.trim_start_matches("cmd,").trim();
        if cmd.is_empty() {
            warn!("Received empty cmd request");
            return true;
        }
        let home = std::env::var("HOME").unwrap_or_else(|_| "/".to_string());
        match Command::new("sh")
            .arg("-c")
            .arg(cmd)
            .current_dir(home)
            .spawn()
        {
            Ok(_) => info!("Launched command: {}", cmd),
            Err(err) => warn!("Failed to launch command '{}': {}", cmd, err),
        }
        true
    }

    /// Send a text message to all sessions.
    pub fn send_text(&self, msg: String) {
        self.broadcast_text(msg.clone());
    }

    /// Store clipboard and broadcast to clients
    pub fn set_clipboard(&self, base64_text: String, revision: u64, origin: &str) {
        let mut clipboard = self.clipboard.lock().unwrap();
        *clipboard = Some(base64_text.clone());
        if let Ok(decoded) = base64::engine::general_purpose::STANDARD.decode(&base64_text) {
            let total_size = decoded.len();
            if total_size > 8192 {
                let mut messages = vec![format!(
                    "clipboard_start,{}",
                    serde_json::json!({
                        "mime": "text/plain", "revision": revision, "origin": origin
                    })
                )];
                // Keep intermediate base64 chunks unpadded so legacy clients
                // can join them before decoding, including split UTF-8 chars.
                for chunk in decoded.chunks(4095) {
                    let encoded = base64::engine::general_purpose::STANDARD.encode(chunk);
                    messages.push(format!("clipboard_data,{}", encoded));
                }
                messages.push("clipboard_finish".to_string());
                self.broadcast_text_batch(messages.into());
                return;
            }
        }

        self.send_text(format!(
            "clipboard,{}",
            serde_json::json!({
                "content": base64_text, "revision": revision, "origin": origin
            })
        ));
    }

    /// All representations come from one Wayland selection revision. Keep the
    /// existing text message unchanged when binary/rich data was not requested.
    pub fn set_clipboard_formats(&self, contents: Vec<(String, Vec<u8>)>, revision: u64) {
        if contents.is_empty() {
            return;
        }
        let plain = contents.iter().find(|(mime, _)| mime == "text/plain");
        if contents.len() == 1 && plain.is_some() {
            self.set_clipboard(
                base64::engine::general_purpose::STANDARD.encode(&plain.unwrap().1),
                revision,
                "remote",
            );
            return;
        }
        *self.clipboard.lock().unwrap() =
            plain.map(|(_, data)| base64::engine::general_purpose::STANDARD.encode(data));
        let specs: Vec<_> = contents
            .iter()
            .map(|(mime, bytes)| serde_json::json!({"mime": mime, "size": bytes.len()}))
            .collect();
        let mut messages = vec![format!(
            "clipboard_start,{}",
            serde_json::json!({"formats":specs, "revision":revision, "origin":"remote"})
        )];
        // 4095 keeps intermediate base64 chunks unpadded.
        let bytes: Vec<_> = contents.into_iter().flat_map(|(_, bytes)| bytes).collect();
        for chunk in bytes.chunks(4095) {
            messages.push(format!(
                "clipboard_data,{}",
                base64::engine::general_purpose::STANDARD.encode(chunk)
            ));
        }
        messages.push("clipboard_finish".into());
        self.broadcast_text_batch(messages.into());
    }

    pub fn display_size(&self) -> (u32, u32) {
        let size = self.display.snapshot().desktop;
        (size.width, size.height)
    }

    pub fn display_message(&self) -> String {
        format!(
            "display,{}",
            serde_json::to_string(&self.display.snapshot()).unwrap()
        )
    }

    pub fn video_receive_level(&self) -> crate::webrtc::video_format::H264Level {
        use crate::webrtc::video_format::{h264_level, MAX_H264_LEVEL};
        let id = self
            .video_receive_levels
            .lock()
            .unwrap()
            .values()
            .copied()
            .min()
            .unwrap_or(MAX_H264_LEVEL);
        h264_level(id).expect("validated H.264 level")
    }

    pub fn set_video_receive_level(&self, id: &str, level: u8) {
        self.video_receive_levels
            .lock()
            .unwrap()
            .insert(id.to_string(), level);
    }

    pub fn remove_video_receive_level(&self, id: &str) {
        self.video_receive_levels.lock().unwrap().remove(id);
    }

    pub fn video_parameters(&self, width: u32, height: u32) -> (u32, u32, u32, u32) {
        let fps = self.runtime_settings.target_fps();
        let kbps = self
            .runtime_settings
            .video_bitrate_kbps()
            .min(self.config.webrtc.video_bitrate_max)
            .max(1);
        if self.config.webrtc.video_codec == crate::config::VideoCodec::H264 {
            let level = self.video_receive_level();
            let (w, h, fps) = level.fit(width, height, fps);
            (w, h, fps, kbps.min(level.max_kbps))
        } else {
            (width, height, fps, kbps)
        }
    }

    /// Update client-reported latency metric (ms)
    pub fn update_client_latency(&self, latency_ms: u64) {
        let mut stats = self.stats.lock().unwrap();
        stats.client_latency_ms = latency_ms;
    }

    /// Update client-reported FPS
    pub fn update_client_fps(&self, fps: u32) {
        let mut stats = self.stats.lock().unwrap();
        stats.client_fps = fps;
    }

    /// Record a protocol classification event
    pub fn record_protocol_classification(&self, kind: &str) {
        let mut stats = self.stats.lock().unwrap();
        match kind {
            "http" => stats.proto_http += 1,
            "ice_tcp" => stats.proto_ice_tcp += 1,
            "tls" => stats.proto_tls += 1,
            _ => stats.proto_unknown += 1,
        }
    }

    /// Build stats JSON payload
    pub fn stats_json(&self) -> String {
        let stats = self.stats.lock().unwrap().clone();
        format!(
            r#"{{"fps":{:.2},"bandwidth":{},"latency":{},"client_latency":{},"client_fps":{},"clients":{},"cpu_percent":{:.1},"mem_used":{},"render_state":"{}","ice_candidates_total":{},"ice_candidates_tcp":{}}}"#,
            stats.fps,
            stats.bandwidth,
            stats.latency_ms,
            stats.client_latency_ms,
            stats.client_fps,
            self.connection_count(),
            stats.cpu_percent,
            stats.mem_used,
            self.render_state().as_str(),
            stats.ice_candidates_total,
            stats.ice_candidates_tcp
        )
    }

    pub fn set_render_state(&self, state: RenderState) {
        self.render_state.store(state as u64, Ordering::Relaxed);
    }

    pub fn render_state(&self) -> RenderState {
        RenderState::from_u64(self.render_state.load(Ordering::Relaxed))
    }

    /// Build UI configuration JSON payload
    pub fn ui_config_json(&self) -> String {
        self.ui_config.to_json()
    }

    /// Get server uptime
    pub fn uptime(&self) -> std::time::Duration {
        self.start_time.elapsed()
    }

    /// Get connection count (WebRTC sessions)
    pub fn connection_count(&self) -> u64 {
        self.webrtc_sessions()
    }

    // WebRTC methods

    /// Request a keyframe from the encoder
    pub fn request_keyframe(&self) {
        self.force_keyframe.store(true, Ordering::Relaxed);
    }

    /// Consume keyframe request flag
    pub fn take_keyframe_request(&self) -> bool {
        self.force_keyframe.swap(false, Ordering::Relaxed)
    }

    pub fn broadcast_rtp(&self, frame: VideoFrame, keyframe: bool) {
        let mut connections = self.connections.lock().unwrap();
        let ready = connections
            .values()
            .any(|c| c.client_visible && c.video.as_ref().is_some_and(|v| !v.blocked()));
        for viewer in connections.values_mut().filter_map(|c| c.video.as_mut()) {
            viewer.send(&frame, keyframe, ready);
        }
    }

    pub fn rtp_receiver_count(&self) -> usize {
        self.connections
            .lock()
            .unwrap()
            .values()
            .filter(|c| c.video.is_some())
            .count()
    }

    pub fn video_plan(&self, target: u32) -> VideoPlan {
        let now = now_millis();
        let connections = self.connections.lock().unwrap();
        let visible = connections
            .values()
            .filter(|c| c.client_visible)
            .filter_map(|c| Some((c.video.as_ref()?, c.client_preview, c.last_client_input_ms)));
        media_track::video_plan(visible, target, now)
    }

    pub fn record_video_skip(&self) {
        let mut connections = self.connections.lock().unwrap();
        for video in connections.values_mut().filter_map(|c| c.video.as_mut()) {
            video.skipped += 1;
        }
    }

    /// Subscribe to audio packets via mpsc
    pub fn subscribe_audio_mpsc(&self) -> mpsc::Receiver<AudioPacket> {
        let (tx, rx) = mpsc::channel(AudioPacket::QUEUE_CAPACITY);
        self.audio_subscribers
            .lock()
            .unwrap()
            .push(Subscriber::new(tx));
        rx
    }

    /// Subscribe to text messages via mpsc
    pub fn subscribe_text_mpsc(&self) -> mpsc::Receiver<TextDelivery> {
        let (tx, rx) = mpsc::channel(256);
        self.text_subscribers.lock().unwrap().push(TextSubscriber {
            tx,
            budget: Arc::new(tokio::sync::Semaphore::new(TEXT_QUEUE_BYTES)),
        });
        rx
    }

    /// Broadcast audio to all subscribers
    pub fn broadcast_audio(&self, packet: AudioPacket) {
        // After a delayed wakeup, don't fill session queues with expired audio.
        if packet.is_fresh(std::time::Instant::now()) {
            deliver(&mut self.audio_subscribers.lock().unwrap(), &packet);
        }
    }

    /// Broadcast text to all subscribers
    pub fn broadcast_text(&self, msg: String) {
        self.broadcast_text_batch(Arc::from(vec![msg]));
    }

    fn broadcast_text_batch(&self, messages: Arc<[String]>) {
        let bytes = messages.iter().map(String::len).sum::<usize>();
        self.text_subscribers.lock().unwrap().retain(|sub| {
            let Ok(bytes) = u32::try_from(bytes) else {
                return false;
            };
            let Ok(budget) = sub.budget.clone().try_acquire_many_owned(bytes) else {
                return false;
            };
            // Disconnect a subscriber that cannot keep up. Never drop part of
            // a control/clipboard message or grow memory without a bound.
            sub.tx
                .try_send(TextDelivery {
                    messages: messages.clone(),
                    _budget: budget,
                })
                .is_ok()
        });
    }

    /// Increment WebRTC session count
    pub fn increment_webrtc_sessions(&self) {
        self.webrtc_session_count.fetch_add(1, Ordering::Relaxed);
    }

    /// Decrement WebRTC session count (saturating to avoid underflow)
    pub fn decrement_webrtc_sessions(&self) {
        let mut current = self.webrtc_session_count.load(Ordering::Relaxed);
        loop {
            if current == 0 {
                break;
            }
            match self.webrtc_session_count.compare_exchange_weak(
                current,
                current - 1,
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                Ok(_) => break,
                Err(actual) => current = actual,
            }
        }
    }

    /// Get WebRTC session count
    pub fn webrtc_sessions(&self) -> u64 {
        self.webrtc_session_count.load(Ordering::Relaxed)
    }

    /// Add a new connection
    pub fn add_connection(
        &self,
        id: String,
        peer_ip: String,
        shutdown_tx: tokio::sync::oneshot::Sender<()>,
    ) {
        let conn = ConnectionInfo {
            id: id.clone(),
            peer_ip,
            connected_at: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs() as i64,
            connection_type: "tcp".to_string(),
            client_info: None,
            client_visible: true,
            client_focused: true,
            client_preview: false,
            input_needs_reset: false,
            video: None,
            last_client_input_ms: 0,
            last_client_focus_ms: now_millis(),
            last_client_hidden_ms: 0,
            last_client_heartbeat_ms: now_millis(),
            last_client_wakeup_ms: now_millis(),
            shutdown_tx: Some(shutdown_tx),
        };
        self.connections.lock().unwrap().insert(id, conn);
    }

    pub fn report_viewport(&self, id: &str, payload: &str) {
        if payload.len() > 1024 {
            return;
        }
        if let Ok(viewport) = serde_json::from_str::<Value>(payload) {
            if !viewport.is_object() {
                return;
            }
            if let Some(connection) = self.connections.lock().unwrap().get_mut(id) {
                let info = connection.client_info.get_or_insert_with(|| json!({}));
                info["viewport"] = viewport;
            }
        }
    }

    /// Update client-reported browser feature information for a connection.
    pub fn update_connection_client_info(&self, id: &str, payload: &str) {
        if payload.len() > 8192 {
            warn!(
                "Ignoring oversized client info payload for connection {}",
                id
            );
            return;
        }
        let Ok(info) = serde_json::from_str::<Value>(payload) else {
            warn!("Ignoring invalid client info payload for connection {}", id);
            return;
        };
        if !info.is_object() {
            warn!(
                "Ignoring non-object client info payload for connection {}",
                id
            );
            return;
        }
        if let Ok(mut conns) = self.connections.lock() {
            if let Some(conn) = conns.get_mut(id) {
                conn.client_info = Some(info);
            }
        }
    }

    /// Update client page visibility/focus information for idle decisions.
    pub fn update_connection_client_activity(&self, id: &str, payload: &str) {
        if payload.len() > 2048 {
            warn!(
                "Ignoring oversized client activity payload for connection {}",
                id
            );
            return;
        }
        let Ok(report) = serde_json::from_str::<ClientActivityReport>(payload) else {
            warn!(
                "Ignoring invalid client activity payload for connection {}",
                id
            );
            return;
        };
        let now = now_millis();
        if let Ok(mut conns) = self.connections.lock() {
            if let Some(conn) = conns.get_mut(id) {
                conn.last_client_heartbeat_ms = now;
                if let Some(preview) = report.preview {
                    conn.client_preview = preview;
                }
                if let Some(visible) = report.visible {
                    if conn.client_visible != visible && !visible {
                        conn.last_client_hidden_ms = now;
                    }
                    if visible && !conn.client_visible {
                        conn.last_client_wakeup_ms = now;
                    }
                    conn.client_visible = visible;
                }
                if let Some(focused) = report.focused {
                    if focused {
                        conn.last_client_focus_ms = now;
                        conn.last_client_wakeup_ms = now;
                    }
                    conn.client_focused = focused;
                }
                if report.input.unwrap_or(false) {
                    conn.last_client_input_ms = now;
                    conn.last_client_focus_ms = now;
                    conn.last_client_wakeup_ms = now;
                    conn.client_visible = true;
                    conn.client_focused = true;
                } else if report.event.as_deref() != Some("heartbeat") {
                    conn.last_client_wakeup_ms = now;
                }
            }
        }
    }

    pub fn record_connection_input_activity(&self, id: &str, affects_seat: bool) {
        let now = now_millis();
        if let Ok(mut conns) = self.connections.lock() {
            if let Some(conn) = conns.get_mut(id) {
                conn.input_needs_reset |= affects_seat;
                conn.client_visible = true;
                conn.client_focused = true;
                conn.last_client_input_ms = now;
                conn.last_client_focus_ms = now;
                conn.last_client_heartbeat_ms = now;
                conn.last_client_wakeup_ms = now;
            }
        }
    }

    pub fn client_viewer_summary(&self) -> ClientViewerSummary {
        const HEARTBEAT_STALE_AFTER_MS: u64 = 30_000;
        const HIDDEN_DEEP_IDLE_AFTER_MS: u64 = 30_000;
        const UNFOCUSED_DEEP_IDLE_AFTER_MS: u64 = 5 * 60_000;
        const RECENT_WAKEUP_AFTER_MS: u64 = 2_000;

        let now = now_millis();
        let Ok(conns) = self.connections.lock() else {
            return ClientViewerSummary::default();
        };
        if conns.is_empty() {
            return ClientViewerSummary::default();
        }

        let mut has_active_viewer = false;
        let mut all_clients_inactive = true;
        let mut has_recent_client_wakeup = false;

        for conn in conns.values() {
            let heartbeat_age = now.saturating_sub(conn.last_client_heartbeat_ms);
            let input_age = now.saturating_sub(conn.last_client_input_ms);
            let focus_age = now.saturating_sub(conn.last_client_focus_ms);
            let wakeup_age = now.saturating_sub(conn.last_client_wakeup_ms);
            let hidden_age = if conn.last_client_hidden_ms == 0 {
                0
            } else {
                now.saturating_sub(conn.last_client_hidden_ms)
            };

            let stale = heartbeat_age > HEARTBEAT_STALE_AFTER_MS;
            let hidden_inactive = !conn.client_visible && hidden_age >= HIDDEN_DEEP_IDLE_AFTER_MS;
            let unfocused_inactive = conn.client_visible
                && !conn.client_preview
                && !conn.client_focused
                && focus_age >= UNFOCUSED_DEEP_IDLE_AFTER_MS
                && input_age >= UNFOCUSED_DEEP_IDLE_AFTER_MS;
            let inactive = stale || hidden_inactive || unfocused_inactive;

            if !inactive {
                all_clients_inactive = false;
            }
            if !stale && conn.client_visible && (conn.client_focused || conn.client_preview) {
                has_active_viewer = true;
            }
            if !stale && wakeup_age <= RECENT_WAKEUP_AFTER_MS {
                has_recent_client_wakeup = true;
            }
        }

        ClientViewerSummary {
            has_connections: true,
            has_active_viewer,
            all_clients_inactive,
            has_recent_client_wakeup,
        }
    }

    /// Remove a connection
    pub fn remove_connection(&self, id: &str) {
        if self
            .connections
            .lock()
            .unwrap()
            .remove(id)
            .is_some_and(|conn| conn.input_needs_reset)
        {
            self.reset_input();
        }
    }

    pub fn disconnect_connection(&self, id: &str) {
        let Some(connection) = self.connections.lock().unwrap().remove(id) else {
            return;
        };
        if let Some(tx) = connection.shutdown_tx {
            let _ = tx.send(());
        }
        if connection.input_needs_reset {
            self.reset_input();
        }
    }

    pub fn release_connection_input(&self, id: &str, explicit: bool) {
        if self
            .connections
            .lock()
            .unwrap()
            .get_mut(id)
            .is_some_and(|conn| {
                std::mem::take(&mut conn.input_needs_reset) || (explicit && !conn.client_preview)
            })
        {
            self.reset_input();
        }
    }

    /// Releases pressed keys and pointer buttons after a controlling view drops.
    fn reset_input(&self) {
        let _ = self.input_sender.send(InputEventData {
            event_type: crate::input::InputEvent::KeyboardReset,
            ..Default::default()
        });
    }

    /// Get all connections as JSON
    pub fn get_connections_json(&self) -> String {
        let conns = self.connections.lock().unwrap();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;

        let items: Vec<Value> = conns
            .values()
            .map(|c| {
                let duration = now - c.connected_at;
                json!({
                    "id": c.id,
                    "peer_ip": c.peer_ip,
                    "connected_at": c.connected_at,
                    "connection_type": c.connection_type,
                    "duration_seconds": duration,
                    "client_info": c.client_info,
                    "client_activity": {
                        "visible": c.client_visible,
                        "focused": c.client_focused,
                        "last_input_ms": c.last_client_input_ms,
                        "last_focus_ms": c.last_client_focus_ms,
                        "last_hidden_ms": c.last_client_hidden_ms,
                        "last_heartbeat_ms": c.last_client_heartbeat_ms,
                        "last_wakeup_ms": c.last_client_wakeup_ms
                    }
                })
            })
            .collect();

        json!({ "connections": items }).to_string()
    }
}

fn now_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RenderState {
    Active = 0,
    ViewerQuietIdle = 1,
    NoViewerIdle = 2,
}

impl RenderState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::ViewerQuietIdle => "viewer_quiet_idle",
            Self::NoViewerIdle => "no_viewer_idle",
        }
    }

    fn from_u64(value: u64) -> Self {
        match value {
            1 => Self::ViewerQuietIdle,
            2 => Self::NoViewerIdle,
            _ => Self::Active,
        }
    }
}

/// Runtime stats snapshot
#[derive(Debug, Clone)]
pub struct RuntimeStats {
    pub fps: f64,
    pub bandwidth: u64,
    pub latency_ms: u64,
    pub client_latency_ms: u64,
    pub client_fps: u32,
    pub total_frames: u64,
    pub total_bytes: u64,
    pub cpu_percent: f64,
    pub mem_used: u64,
    pub ice_candidates_total: u64,
    pub ice_candidates_tcp: u64,
    /// Protocol classification counters
    pub proto_http: u64,
    pub proto_ice_tcp: u64,
    pub proto_tls: u64,
    pub proto_unknown: u64,
}

impl Default for RuntimeStats {
    fn default() -> Self {
        Self {
            fps: 0.0,
            bandwidth: 0,
            latency_ms: 0,
            client_latency_ms: 0,
            client_fps: 0,
            total_frames: 0,
            total_bytes: 0,
            cpu_percent: 0.0,
            mem_used: 0,
            ice_candidates_total: 0,
            ice_candidates_tcp: 0,
            proto_http: 0,
            proto_ice_tcp: 0,
            proto_tls: 0,
            proto_unknown: 0,
        }
    }
}

#[cfg(test)]
mod delivery_tests {
    use super::*;

    #[test]
    fn brief_congestion_drops_items_and_sustained_congestion_disconnects() {
        let (tx, mut rx) = mpsc::channel(1);
        let mut subs = vec![Subscriber::new(tx)];
        assert!(!deliver(&mut subs, &1));
        assert!(!deliver(&mut subs, &2)); // full: dropped, still subscribed
        assert_eq!(subs.len(), 1);
        assert_eq!(rx.try_recv().unwrap(), 1);
        assert!(deliver(&mut subs, &3)); // recovered
        assert!(!deliver(&mut subs, &4));
        subs[0].congested_since =
            Some(std::time::Instant::now() - CONGESTION_LIMIT - std::time::Duration::from_secs(1));
        deliver(&mut subs, &5);
        assert!(subs.is_empty());
        let (closed, receiver) = mpsc::channel::<i32>(1);
        drop(receiver);
        let mut subs = vec![Subscriber::new(closed)];
        deliver(&mut subs, &1);
        assert!(subs.is_empty());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn taskbar_lists_windows_and_application_tabs() {
        let empty: serde_json::Value =
            serde_json::from_str(&taskbar_json(vec![], &TaskbarApps::default(), None)).unwrap();
        assert_eq!(
            empty,
            json!({"windows": [], "apps": [], "ordered_ids": [], "order_revision": 0})
        );
        for seen in [false, true] {
            let worker: Value =
                serde_json::from_str(&taskbar_json(vec![], &TaskbarApps::default(), Some(seen)))
                    .unwrap();
            assert_eq!(worker["window_seen"], seen);
            assert_eq!(worker["windows"], json!([]));
        }
        let apps = [
            StreamApp {
                id: "local".into(),
                name: "Chrome".into(),
                name_revision: 0,
                can_rename: true,
                kind: "shared",
                status: "starting",
                icon_version: None,
                unread: 0,
                preview_supported: true,
            },
            StreamApp {
                id: "mapping".into(),
                name: "Remote".into(),
                name_revision: 0,
                can_rename: true,
                kind: "remote",
                status: "auth_required",
                icon_version: None,
                unread: 0,
                preview_supported: false,
            },
        ];
        let value: serde_json::Value = serde_json::from_str(&taskbar_json(
            vec![json!({"id": 0, "title": "Files"})],
            &TaskbarApps {
                apps: apps.to_vec(),
                ..Default::default()
            },
            None,
        ))
        .unwrap();
        assert_eq!(value["windows"][0]["title"], "Files");
        assert_eq!(
            value["apps"],
            json!([
                {"id": "local", "name": "Chrome", "name_revision": 0, "can_rename": true, "kind": "shared", "status": "starting", "preview_supported": true},
                {"id": "mapping", "name": "Remote", "name_revision": 0, "can_rename": true, "kind": "remote", "status": "auth_required", "preview_supported": false},
            ])
        );
    }

    #[test]
    fn only_changed_application_tabs_resend_the_taskbar() {
        let (input, _) = mpsc::unbounded_channel();
        let config = Config::default();
        let state = SharedState::new(
            config.clone(),
            UiConfig::from_env(&config),
            input,
            Arc::new(RuntimeSettings::new(&config)),
            None,
            None,
        );
        let app = StreamApp {
            id: "app".into(),
            name: "App".into(),
            name_revision: 0,
            can_rename: true,
            kind: "remote",
            status: "connecting",
            icon_version: None,
            unread: 0,
            preview_supported: false,
        };
        state.set_taskbar_apps(TaskbarApps {
            apps: vec![app.clone()],
            ..Default::default()
        });
        assert_eq!(state.apps_generation.load(Ordering::Relaxed), 1);
        state.set_taskbar_apps(TaskbarApps {
            apps: vec![app.clone()],
            ..Default::default()
        });
        assert_eq!(state.apps_generation.load(Ordering::Relaxed), 1);
        state.set_taskbar_apps(TaskbarApps {
            apps: vec![StreamApp {
                status: "connected",
                ..app
            }],
            ..Default::default()
        });
        assert_eq!(state.apps_generation.load(Ordering::Relaxed), 2);
        assert_eq!(state.taskbar_apps().apps[0].status, "connected");
    }

    #[test]
    fn visible_preview_stays_awake_without_owning_input() {
        let (input, mut events) = mpsc::unbounded_channel();
        let config = Config::default();
        let state = SharedState::new(
            config.clone(),
            UiConfig::from_env(&config),
            input,
            Arc::new(RuntimeSettings::new(&config)),
            None,
            None,
        );
        state.add_connection(
            "preview".into(),
            "127.0.0.1".into(),
            tokio::sync::oneshot::channel().0,
        );
        state.update_connection_client_activity(
            "preview",
            r#"{"visible":true,"focused":false,"preview":true}"#,
        );
        {
            let mut connections = state.connections.lock().unwrap();
            let connection = connections.get_mut("preview").unwrap();
            let earlier = now_millis().saturating_sub(360_000);
            connection.last_client_focus_ms = earlier;
            connection.last_client_input_ms = earlier;
        }
        assert!(state.client_viewer_summary().has_active_viewer);
        assert!(!state.client_viewer_summary().all_clients_inactive);

        state.update_connection_client_activity(
            "preview",
            r#"{"visible":false,"focused":false,"preview":true}"#,
        );
        state
            .connections
            .lock()
            .unwrap()
            .get_mut("preview")
            .unwrap()
            .last_client_hidden_ms = now_millis().saturating_sub(60_000);
        assert!(state.client_viewer_summary().all_clients_inactive);
        state.record_connection_input_activity("preview", false);
        state.release_connection_input("preview", true);
        state.release_connection_input("preview", false);
        state.remove_connection("preview");
        assert!(events.try_recv().is_err());

        state.add_connection(
            "control".into(),
            "127.0.0.1".into(),
            tokio::sync::oneshot::channel().0,
        );
        state.record_connection_input_activity("control", true);
        state.remove_connection("control");
        assert_eq!(
            events.try_recv().unwrap().event_type,
            crate::input::InputEvent::KeyboardReset
        );
    }

    #[test]
    fn clipboard_chunks_join_as_valid_base64_with_revision_metadata() {
        let (input, _) = mpsc::unbounded_channel();
        let config = Config::default();
        let state = SharedState::new(
            config.clone(),
            UiConfig::from_env(&config),
            input,
            Arc::new(RuntimeSettings::new(&config)),
            None,
            None,
        );
        let mut rx = state.subscribe_text_mpsc();
        // More than 256 chunks: the old per-fragment queue silently lost its tail.
        let text = "中文😀\n".repeat(120000);
        state.set_clipboard(
            base64::engine::general_purpose::STANDARD.encode(&text),
            8,
            "remote",
        );
        let delivery = rx.try_recv().unwrap();
        assert!(delivery.messages.len() > 256);
        let mut messages = delivery.messages.iter();
        let start = messages.next().unwrap();
        assert!(start.starts_with("clipboard_start,"));
        assert!(start.contains("\"revision\":8"));
        let mut data = String::new();
        for message in messages {
            if message == "clipboard_finish" {
                break;
            }
            data.push_str(message.strip_prefix("clipboard_data,").unwrap());
        }
        assert_eq!(
            base64::engine::general_purpose::STANDARD
                .decode(data)
                .unwrap(),
            text.as_bytes()
        );
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn control_delivery_holds_its_byte_budget_and_closes_instead_of_dropping_data() {
        let (input, _) = mpsc::unbounded_channel();
        let config = Config::default();
        let state = SharedState::new(
            config.clone(),
            UiConfig::from_env(&config),
            input,
            Arc::new(RuntimeSettings::new(&config)),
            None,
            None,
        );
        let mut rx = state.subscribe_text_mpsc();
        let budget = Arc::new(tokio::sync::Semaphore::new(64));
        state.text_subscribers.lock().unwrap()[0].budget = budget.clone();
        state.send_text("a".repeat(40));
        let first = rx.try_recv().unwrap();
        assert_eq!(budget.available_permits(), 24);
        drop(first);
        assert_eq!(budget.available_permits(), 64);
        state.send_text("b".repeat(40));
        state.send_text("c".repeat(40));
        let last = rx.try_recv().unwrap();
        assert_eq!(last.messages.as_ref(), &["b".repeat(40)]);
        assert!(matches!(
            rx.try_recv(),
            Err(mpsc::error::TryRecvError::Disconnected)
        ));
        drop(last);
        assert_eq!(budget.available_permits(), 64);
    }

    #[test]
    fn order_and_peer_identity_changes_resend_even_without_stream_tabs() {
        let (input, _) = mpsc::unbounded_channel();
        let config = Config::default();
        let state = SharedState::new(
            config.clone(),
            UiConfig::from_env(&config),
            input,
            Arc::new(RuntimeSettings::new(&config)),
            None,
            None,
        );
        let mut snapshot = TaskbarApps {
            order: crate::apps::store::AppOrder {
                ordered_ids: vec!["a".into(), "b".into()],
                order_revision: 2,
            },
            ..Default::default()
        };
        state.set_taskbar_apps(snapshot.clone());
        assert_eq!(state.apps_generation.load(Ordering::Relaxed), 1);
        snapshot.order.ordered_ids.reverse();
        snapshot.order.order_revision += 1;
        state.set_taskbar_apps(snapshot.clone());
        state.set_taskbar_apps(snapshot.clone());
        assert_eq!(state.apps_generation.load(Ordering::Relaxed), 2);
        snapshot.window_apps.insert(42, "a".into());
        state.set_taskbar_apps(snapshot.clone());
        assert_eq!(state.apps_generation.load(Ordering::Relaxed), 3);
        let message: Value = serde_json::from_str(&taskbar_json(vec![], &snapshot, None)).unwrap();
        assert_eq!(message["ordered_ids"], json!(["b", "a"]));
        assert_eq!(message["order_revision"], 3);
        assert_eq!(message["apps"], json!([]));
        snapshot.names.insert(
            "a".into(),
            TaskbarAppName {
                name: "Renamed".into(),
                name_revision: 1,
                can_rename: true,
            },
        );
        state.set_taskbar_apps(snapshot.clone());
        assert_eq!(state.apps_generation.load(Ordering::Relaxed), 4);
        state.set_taskbar_apps(snapshot);
        assert_eq!(state.apps_generation.load(Ordering::Relaxed), 4);
    }

    #[test]
    fn dropped_connections_release_pressed_input() {
        let (input, mut events) = mpsc::unbounded_channel();
        let config = Config::default();
        let state = SharedState::new(
            config.clone(),
            UiConfig::from_env(&config),
            input,
            Arc::new(RuntimeSettings::new(&config)),
            None,
            None,
        );
        let reset = |events: &mut mpsc::UnboundedReceiver<InputEventData>| {
            let mut count = 0;
            while let Ok(event) = events.try_recv() {
                assert!(matches!(
                    event.event_type,
                    crate::input::InputEvent::KeyboardReset
                ));
                count += 1;
            }
            count
        };
        for disconnect in [false, true] {
            state.add_connection(
                "one".into(),
                "192.0.2.1".into(),
                tokio::sync::oneshot::channel().0,
            );
            state.record_connection_input_activity("one", true);
            if disconnect {
                state.disconnect_connection("one");
            }
            // Its session ends afterwards and removes it once more.
            state.remove_connection("one");
            assert_eq!(reset(&mut events), 1);
        }
        state.remove_connection("missing");
        state.add_connection(
            "opening".into(),
            "192.0.2.1".into(),
            tokio::sync::oneshot::channel().0,
        );
        state.remove_connection("opening");
        state.add_connection(
            "channel".into(),
            "192.0.2.1".into(),
            tokio::sync::oneshot::channel().0,
        );
        state.record_connection_input_activity("channel", true);
        state.release_connection_input("channel", false);
        state.remove_connection("channel");
        assert_eq!(reset(&mut events), 1);
        assert_eq!(reset(&mut events), 0);
    }
}
