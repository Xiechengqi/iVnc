//! WebRTC Session Management (str0m)
//!
//! Manages the lifecycle of WebRTC sessions including:
//! - Session creation via SDP offer/answer
//! - ICE-TCP connection acceptance and routing
//! - Session state tracking and cleanup

use super::rtc_session::{self, RtcSession};
use super::WebRTCError;
use crate::clipboard::ClipboardReceiver;
use crate::config::WebRTCConfig;
use crate::file_upload::{FileUploadHandler, FileUploadSettings};
use crate::input::InputEventData;
use crate::runtime_settings::RuntimeSettings;
use crate::web::SharedState;

use log::{debug, info, warn};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::AsyncReadExt;
use tokio::net::TcpStream;
use tokio::sync::{mpsc, RwLock};

use str0m::{Input, Output};

/// How long a pending session can wait for a TCP connection before being reaped.
const PENDING_SESSION_TTL: Duration = Duration::from_secs(30);
/// Max time to wait for a complete initial RFC 4571 frame.
const INITIAL_FRAME_TIMEOUT: Duration = Duration::from_secs(2);
/// Read chunk size while assembling the first RFC 4571 frame.
const INITIAL_READ_CHUNK: usize = 1024;
/// Upper bound on buffered bytes while waiting for the first frame.
const MAX_INITIAL_BUFFER: usize = super::tcp_framing::MAX_RFC4571_FRAME * 2 + 2048;

/// Session manager for handling multiple str0m WebRTC sessions.
///
/// Unlike the old webrtc-rs SessionManager, this one:
/// - Creates str0m Rtc instances (synchronous, Sans-I/O)
/// - Injects TCP passive ICE candidates (same port as HTTP)
/// - Hands off TCP connections to per-session drive loops
/// - Does NOT manage external relay servers
pub struct SessionManager {
    /// Active sessions awaiting TCP connection (after SDP but before ICE-TCP)
    pending_sessions: Arc<RwLock<HashMap<String, PendingSession>>>,
    /// WebRTC configuration
    config: WebRTCConfig,
    /// Input event sender
    input_tx: mpsc::UnboundedSender<InputEventData>,
    /// File upload settings
    upload_settings: FileUploadSettings,
    /// Runtime settings
    runtime_settings: Arc<RuntimeSettings>,
    /// Shared state
    shared_state: Arc<SharedState>,
    /// Maximum concurrent sessions
    max_sessions: usize,
    /// The listen address for TCP passive candidates
    listen_addr: SocketAddr,
}

/// A pending session wraps an RtcSession with a creation timestamp for TTL cleanup.
struct PendingSession {
    session: RtcSession,
    candidate_addr: SocketAddr,
    created_at: Instant,
    auth: crate::web::auth::AuthContext,
}

impl SessionManager {
    /// Create a new session manager.
    ///
    /// `listen_addr` is the public-facing address to advertise in ICE TCP
    /// passive candidates. This should be the address the browser will
    /// connect to (e.g., the tunnel endpoint's public IP:port).
    pub fn new(
        config: WebRTCConfig,
        input_tx: mpsc::UnboundedSender<InputEventData>,
        upload_settings: FileUploadSettings,
        runtime_settings: Arc<RuntimeSettings>,
        shared_state: Arc<SharedState>,
        max_sessions: usize,
        listen_addr: SocketAddr,
    ) -> Self {
        let mgr = Self {
            pending_sessions: Arc::new(RwLock::new(HashMap::new())),
            config,
            input_tx,
            upload_settings,
            runtime_settings,
            shared_state,
            max_sessions,
            listen_addr,
        };

        // Spawn a background task to reap stale pending sessions
        let pending = mgr.pending_sessions.clone();
        let state = mgr.shared_state.clone();
        tokio::spawn(async move {
            reap_stale_sessions(pending, state).await;
        });

        mgr
    }

    /// Create a new session and process the SDP offer.
    ///
    /// Returns (session_id, answer_sdp).
    /// The session is stored in `pending_sessions` until a TCP connection
    /// arrives and is matched via `accepts()`.
    pub async fn create_session_with_offer(
        &self,
        offer_sdp: &str,
        client_host: Option<&str>,
        auth: crate::web::auth::AuthContext,
        remote: bool,
    ) -> Result<(String, String), WebRTCError> {
        let session_id = uuid::Uuid::new_v4().to_string();

        // Create str0m Rtc instance
        let mut session = RtcSession::new(session_id.clone(), self.config.video_codec, offer_sdp);

        // Determine the ICE candidate address.
        // If the browser connected via a tunnel/proxy, use the Host header
        // so the ICE-TCP candidate points to the same public address.
        let candidate_addr =
            resolve_candidate_addr(&self.config, client_host, self.listen_addr).await;

        // Add TCP passive candidate
        session.add_local_tcp_candidate(candidate_addr)?;
        info!(
            "Session {} added TCP candidate: {} (host header: {:?})",
            session_id, candidate_addr, client_host
        );

        session
            .uplink
            .configure(self.shared_state.config.uplink.clone(), remote);
        let answer_sdp = session.accept_offer(offer_sdp)?;
        info!(
            "Session {} negotiated SDP ({} offer bytes, {} answer bytes)",
            session_id,
            offer_sdp.len(),
            answer_sdp.len()
        );

        // Check capacity and insert under a single write lock to avoid TOCTOU race
        let mut pending = self.pending_sessions.write().await;
        if pending.len() >= self.max_sessions {
            return Err(WebRTCError::ConnectionFailed(
                "Maximum sessions reached".to_string(),
            ));
        }
        session.register_video_limit(self.shared_state.clone());
        pending.insert(
            session_id.clone(),
            PendingSession {
                session,
                candidate_addr,
                created_at: Instant::now(),
                auth,
            },
        );
        self.shared_state.increment_webrtc_sessions();

        Ok((session_id, answer_sdp))
    }

    /// Remove a pending session by ID (e.g., when signaling WebSocket closes).
    ///
    /// Returns true if a session was removed.
    pub async fn remove_pending_session(&self, session_id: &str) -> bool {
        let mut pending = self.pending_sessions.write().await;
        if pending.remove(session_id).is_some() {
            self.shared_state.decrement_webrtc_sessions();
            info!("Removed pending session: {}", session_id);
            true
        } else {
            false
        }
    }

    /// Try to match an incoming TCP connection to a pending session.
    ///
    /// Called by the TCP protocol splitter when it detects ICE/DTLS
    /// first byte on an accepted connection. The first packet is used
    /// to identify which Rtc instance should handle this connection
    /// via `rtc.accepts()`.
    ///
    /// If matched, the session is removed from pending and spawned
    /// as a drive loop task.
    pub async fn handle_ice_tcp_connection(
        &self,
        mut tcp_stream: TcpStream,
        peer_addr: SocketAddr,
        _local_addr: SocketAddr,
        first_packet: &[u8],
    ) -> Result<(), WebRTCError> {
        // Decode RFC 4571 framing — the raw TCP data has a 2-byte length prefix
        let mut decoder = super::tcp_framing::TcpFrameDecoder::new();
        decoder.extend(first_packet);
        let mut frames: Vec<Vec<u8>> = Vec::new();
        let mut total_read = first_packet.len();

        let start = tokio::time::Instant::now();
        let timeout_err = || {
            WebRTCError::ConnectionFailed(format!(
                "Timed out waiting for first RFC 4571 frame after {:?}",
                start.elapsed()
            ))
        };
        let deadline = start + INITIAL_FRAME_TIMEOUT;
        loop {
            match decoder.next_packet() {
                Ok(Some(pkt)) => {
                    frames.push(pkt);
                    break;
                }
                Ok(None) => {
                    if total_read > MAX_INITIAL_BUFFER {
                        return Err(WebRTCError::ConnectionFailed(
                            format!(
                                "Excessive data without a complete RFC 4571 frame (read {} bytes, max {} bytes)",
                                total_read,
                                MAX_INITIAL_BUFFER
                            ),
                        ));
                    }
                    let mut tmp = vec![0u8; INITIAL_READ_CHUNK];
                    let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
                    if remaining.is_zero() {
                        return Err(timeout_err());
                    }
                    let read_res = tokio::time::timeout(remaining, tcp_stream.read(&mut tmp)).await;
                    let n = match read_res {
                        Ok(Ok(0)) => {
                            return Err(WebRTCError::ConnectionFailed(
                                "Connection closed before first RFC 4571 frame".to_string(),
                            ));
                        }
                        Ok(Ok(n)) => n,
                        Ok(Err(e)) => {
                            return Err(WebRTCError::ConnectionFailed(format!(
                                "TCP read error before first frame: {}",
                                e
                            )));
                        }
                        Err(_) => {
                            return Err(timeout_err());
                        }
                    };
                    total_read += n;
                    tmp.truncate(n);
                    decoder.extend(&tmp);
                }
                Err(e) => {
                    return Err(WebRTCError::ConnectionFailed(format!(
                        "Invalid RFC 4571 frame in first packet: {:?}",
                        e
                    )));
                }
            }
        }

        // Drain any additional complete frames already buffered.
        loop {
            match decoder.next_packet() {
                Ok(Some(pkt)) => frames.push(pkt),
                Ok(None) => break,
                Err(e) => {
                    return Err(WebRTCError::ConnectionFailed(format!(
                        "Invalid RFC 4571 frame after first packet: {:?}",
                        e
                    )));
                }
            }
        }

        let ice_pkt = frames.get(0).cloned().ok_or_else(|| {
            WebRTCError::ConnectionFailed("No RFC 4571 frames decoded".to_string())
        })?;

        let mut pending = self.pending_sessions.write().await;

        // Find the session that accepts this deframed ICE packet
        let mut matched_id = None;
        for (id, ps) in pending.iter() {
            let recv = str0m::net::Receive {
                proto: str0m::net::Protocol::Tcp,
                source: peer_addr,
                destination: ps.candidate_addr,
                contents: match (&*ice_pkt).try_into() {
                    Ok(c) => c,
                    Err(_) => continue,
                },
            };
            let input = Input::Receive(std::time::Instant::now(), recv);
            if ps.session.rtc.accepts(&input) {
                matched_id = Some(id.clone());
                break;
            }
        }

        let session_id = matched_id.ok_or_else(|| {
            WebRTCError::SessionNotFound("No session accepts this TCP connection".to_string())
        })?;

        let ps = pending.remove(&session_id).unwrap();
        let mut session = ps.session;
        let candidate_addr = ps.candidate_addr;
        let auth = ps.auth;
        drop(pending);

        info!(
            "Session {} matched TCP connection from {}",
            session_id, peer_addr
        );

        // Create shutdown channel for connection management
        let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel();

        // Track connection
        self.shared_state.add_connection(
            session_id.clone(),
            peer_addr.ip().to_string(),
            shutdown_tx,
        );

        // Answer the ICE check before scheduling the task. Leave any
        // unwritten bytes in the same buffer used by the drive loop.
        if let Err(err) = start_ice(
            &mut session,
            &frames,
            peer_addr,
            candidate_addr,
            &tcp_stream,
        ) {
            self.shared_state.remove_connection(&session_id);
            self.shared_state.decrement_webrtc_sessions();
            return Err(err);
        }

        // Spawn the session drive loop
        let shared_state = self.shared_state.clone();
        let input_tx = self.input_tx.clone();
        let upload_handler =
            FileUploadHandler::new(self.upload_settings.clone(), shared_state.uploads.clone());
        let clipboard = Arc::new(Mutex::new(ClipboardReceiver::new(
            self.shared_state.clone(),
        )));
        let runtime_settings = self.runtime_settings.clone();

        let initial_buffer = decoder.take_remaining();
        tokio::spawn(async move {
            rtc_session::drive_session(
                session,
                tcp_stream,
                peer_addr,
                candidate_addr,
                shared_state,
                input_tx,
                upload_handler,
                clipboard,
                runtime_settings,
                initial_buffer,
                shutdown_rx,
                auth,
            )
            .await;
        });

        Ok(())
    }

    /// Get WebRTC configuration
    pub fn config(&self) -> &WebRTCConfig {
        &self.config
    }

    /// Get the ICE-TCP candidate listen address.
    pub fn listen_addr(&self) -> SocketAddr {
        self.listen_addr
    }
}

/// Reap pending sessions and parked uploads even when no clients connect.
async fn reap_stale_sessions(
    pending: Arc<RwLock<HashMap<String, PendingSession>>>,
    shared_state: Arc<SharedState>,
) {
    let mut interval = tokio::time::interval(Duration::from_secs(10));
    loop {
        interval.tick().await;
        let now = tokio::time::Instant::now().into_std();
        shared_state.uploads.lock().unwrap().reap(now);
        let mut map = pending.write().await;
        let stale: Vec<String> = map
            .iter()
            .filter(|(_, ps)| now.duration_since(ps.created_at) > PENDING_SESSION_TTL)
            .map(|(id, _)| id.clone())
            .collect();
        for id in &stale {
            map.remove(id);
            shared_state.decrement_webrtc_sessions();
            warn!("Reaped stale pending session: {}", id);
        }
    }
}

#[tokio::test(start_paused = true)]
async fn idle_upload_cleanup_runs_without_another_request_and_on_shutdown() {
    use crate::config::{ui::UiConfig, Config};
    let config = Config::default();
    let state = Arc::new(SharedState::new(
        config.clone(),
        UiConfig::from_env(&config),
        mpsc::unbounded_channel().0,
        Arc::new(RuntimeSettings::new(&config)),
        None,
        None,
    ));
    state.set_shutdown_flag(Arc::default());
    let root = tempfile::tempdir().unwrap();
    let park = || {
        let mut h = FileUploadHandler::new(
            FileUploadSettings {
                upload_dir: Some(root.path().into()),
                allow_upload: true,
            },
            state.uploads.clone(),
        );
        h.control(r#"{"action":"start","id":1,"name":"a","size":2,"resume":true}"#);
        h.handle_binary(b"\x02\0\0\0\x01a");
    };
    let parts = || root.path().read_dir().unwrap().count();
    tokio::spawn(reap_stale_sessions(Arc::default(), state.clone()));
    park();
    tokio::time::sleep(Duration::from_secs(599)).await;
    assert_eq!(parts(), 1);
    tokio::time::sleep(Duration::from_secs(12)).await;
    assert_eq!(parts(), 0);
    park();
    assert_eq!(parts(), 1);
    assert!(state.request_shutdown());
    assert_eq!(parts(), 0);
}

fn start_ice(
    session: &mut RtcSession,
    frames: &[Vec<u8>],
    source: SocketAddr,
    destination: SocketAddr,
    stream: &TcpStream,
) -> Result<(), WebRTCError> {
    for packet in frames {
        let recv = str0m::net::Receive {
            proto: str0m::net::Protocol::Tcp,
            source,
            destination,
            contents: packet
                .as_slice()
                .try_into()
                .map_err(|e| WebRTCError::ConnectionFailed(format!("Initial packet: {e}")))?,
        };
        session
            .rtc
            .handle_input(Input::Receive(Instant::now(), recv))
            .map_err(|e| WebRTCError::ConnectionFailed(format!("handle_input: {e}")))?;
        loop {
            match session.rtc.poll_output() {
                Ok(Output::Transmit(t)) => session.output.push(&t.contents)?,
                Ok(Output::Event(event)) => {
                    debug!("Session {} initial event: {:?}", session.id, event)
                }
                Ok(Output::Timeout(_)) => break,
                Err(e) => {
                    return Err(WebRTCError::ConnectionFailed(format!(
                        "Initial poll_output: {e}"
                    )))
                }
            }
        }
    }
    if session.output.len() > 0 {
        match stream.try_write(session.output.chunk()) {
            Ok(n) => session.output.written(n),
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(e) => {
                return Err(WebRTCError::ConnectionFailed(format!(
                    "Initial TCP write: {e}"
                )))
            }
        }
    }
    Ok(())
}

/// Parse a Host header value (e.g. "example.com:8008" or "1.2.3.4:8008")
/// into a SocketAddr. Falls back to `default_port` if no port is specified.
async fn parse_host_to_addr(host: &str, default_port: u16) -> Option<SocketAddr> {
    // Try direct parse first (covers "1.2.3.4:8008")
    if let Ok(addr) = host.parse::<SocketAddr>() {
        return Some(addr);
    }
    // Try as "host:port" where host is a domain or bare IP
    if let Some((h, p)) = host.rsplit_once(':') {
        if let Ok(port) = p.parse::<u16>() {
            if let Ok(ip) = h.parse::<std::net::IpAddr>() {
                return Some(SocketAddr::new(ip, port));
            }
            // Domain name — resolve it
            return tokio::net::lookup_host((h, port)).await.ok()?.next();
        }
    }
    // Bare host without port
    if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        return Some(SocketAddr::new(ip, default_port));
    }
    tokio::net::lookup_host((host, default_port))
        .await
        .ok()?
        .next()
}

async fn resolve_candidate_addr(
    config: &WebRTCConfig,
    client_host: Option<&str>,
    listen_addr: SocketAddr,
) -> SocketAddr {
    if let Some(ref public_candidate) = config.public_candidate {
        match public_candidate.parse::<SocketAddr>() {
            Ok(addr) => return addr,
            Err(e) => {
                warn!(
                    "Invalid public_candidate '{}': {} (falling back to other sources)",
                    public_candidate, e
                );
            }
        }
    }

    if config.candidate_from_host_header {
        if let Some(host) = client_host {
            if let Some(addr) = parse_host_to_addr(host, listen_addr.port()).await {
                return addr;
            }
        }
    }

    listen_addr
}
