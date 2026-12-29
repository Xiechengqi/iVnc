//! WebRTC Signaling Server (str0m)
//!
//! Handles WebRTC signaling over WebSocket connections.
//! With str0m, the flow is:
//! 1. Browser sends SDP offer via WebSocket
//! 2. Server creates str0m Rtc, accepts offer, returns answer with TCP candidate
//! 3. Browser connects via ICE-TCP to the same port
//! 4. TCP protocol splitter routes the connection to the matching session

#![allow(dead_code)]

use crate::web::SharedState;
use crate::webrtc::signaling::SignalingParser;
use crate::webrtc::{SessionManager, SignalingMessage};
use axum::extract::ws::{Message, WebSocket};
use futures::{SinkExt, StreamExt};
use log::{debug, error, info, warn};
use serde_json::json;
use serde_json::Value;
use std::sync::Arc;
use tokio::sync::mpsc;

/// Signaling server configuration
#[derive(Debug, Clone)]
pub struct SignalingConfig {
    /// WebSocket endpoint path
    pub path: String,
    /// Ping interval in seconds
    pub ping_interval_secs: u64,
    /// Connection timeout in seconds
    pub timeout_secs: u64,
}

impl Default for SignalingConfig {
    fn default() -> Self {
        Self {
            path: "/webrtc".to_string(),
            ping_interval_secs: 30,
            timeout_secs: 60,
        }
    }
}

/// Replies wait this long for queue space. A writer that cannot send for this
/// long closes the queue, which ends the connection.
const REPLY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// Handle a WebRTC signaling WebSocket connection
pub async fn handle_signaling_connection(
    socket: WebSocket,
    state: Arc<SharedState>,
    session_manager: Arc<SessionManager>,
    client_host: Option<String>,
    auth: crate::web::auth::AuthContext,
    remote: bool,
) {
    info!(
        "New signaling WebSocket connection established (host: {:?})",
        client_host
    );
    let (mut ws_sender, mut ws_receiver) = socket.split();

    // Create a channel for sending messages
    let (tx, mut rx) = mpsc::channel::<String>(64);

    // Spawn task to forward messages to WebSocket
    let send_task = tokio::spawn(async move {
        while let Some(msg) = rx.recv().await {
            if !matches!(
                tokio::time::timeout(
                    std::time::Duration::from_secs(10),
                    ws_sender.send(Message::Text(msg.into()))
                )
                .await,
                Ok(Ok(()))
            ) {
                break;
            }
        }
    });

    // Session ID for this connection
    let mut session_id: Option<String> = None;
    let mut wire_format = WireFormat::Selkies;

    // Process incoming messages
    let auth_cancelled = auth.cancelled();
    tokio::pin!(auth_cancelled);
    loop {
        // A stalled writer closes the queue after its send timeout.
        if tx.is_closed() {
            break;
        }
        let result = tokio::select! {
            biased;
            _ = &mut auth_cancelled => break,
            result = ws_receiver.next() => result,
        };
        let Some(result) = result else {
            break;
        };
        match result {
            Ok(Message::Text(text)) => {
                let text_str: &str = text.as_ref();

                if let Some(reply) = handle_gstreamer_control_message(text_str, &mut wire_format) {
                    let _ = tx.send_timeout(reply, REPLY_TIMEOUT).await;
                    continue;
                }

                if let Some(msg) = parse_gstreamer_json_message(text_str) {
                    wire_format = WireFormat::GStreamer;
                    if let Some(response) = handle_signaling_message(
                        msg,
                        &mut session_id,
                        &state,
                        &session_manager,
                        &tx,
                        wire_format,
                        client_host.as_deref(),
                        remote,
                        &auth,
                    )
                    .await
                    {
                        let _ = tx.send_timeout(response, REPLY_TIMEOUT).await;
                    }
                    continue;
                }

                match SignalingParser::parse(text_str) {
                    Ok(msg) => {
                        if let Some(response) = handle_signaling_message(
                            msg,
                            &mut session_id,
                            &state,
                            &session_manager,
                            &tx,
                            wire_format,
                            client_host.as_deref(),
                            remote,
                            &auth,
                        )
                        .await
                        {
                            let _ = tx.send_timeout(response, REPLY_TIMEOUT).await;
                        }
                    }
                    Err(e) => {
                        warn!("Invalid signaling message: {}", e);
                        let error = SignalingMessage::error(
                            "PARSE_ERROR",
                            &e.to_string(),
                            session_id.clone(),
                        );
                        if let Some(msg) = format_signaling_message(&error, wire_format, &state) {
                            let _ = tx.send_timeout(msg, REPLY_TIMEOUT).await;
                        }
                    }
                }
            }
            Ok(Message::Binary(_)) => {
                debug!("Received binary message on signaling channel");
            }
            Ok(Message::Ping(_data)) => {
                debug!("Received ping on signaling channel");
            }
            Ok(Message::Close(_)) => {
                info!("Signaling connection closed");
                break;
            }
            Err(e) => {
                error!("WebSocket error: {}", e);
                break;
            }
            _ => {}
        }
    }

    // Clean up send task
    send_task.abort();

    // Clean up pending session if the WebSocket closes before ICE-TCP connects
    if let Some(ref sid) = session_id {
        session_manager.remove_pending_session(sid).await;
        if crate::remote::worker::is_worker() {
            state.disconnect_connection(sid);
        }
    }

    info!(
        "Signaling connection handler finished (session: {:?})",
        session_id
    );
}

/// Handle a single signaling message.
///
/// With str0m, the signaling flow is simpler:
/// - Offer → create_session_with_offer() → returns answer with TCP candidate
/// - No ICE trickle needed (server injects a single TCP passive candidate)
/// - No ICE candidate forwarding from server to browser
/// - Browser ICE candidates are ignored (ICE-lite server doesn't need them)
async fn handle_signaling_message(
    message: SignalingMessage,
    session_id: &mut Option<String>,
    state: &Arc<SharedState>,
    session_manager: &Arc<SessionManager>,
    tx: &mpsc::Sender<String>,
    wire_format: WireFormat,
    client_host: Option<&str>,
    remote: bool,
    auth: &crate::web::auth::AuthContext,
) -> Option<String> {
    match message {
        SignalingMessage::Offer {
            sdp,
            session_id: provided_session_id,
        } => {
            if let Some(old) = session_id.take() {
                session_manager.remove_pending_session(&old).await;
                state.disconnect_connection(&old);
            }
            // Create session and accept offer in one step
            match session_manager
                .create_session_with_offer(&sdp, client_host, auth.clone(), remote)
                .await
            {
                Ok((sid, answer_sdp)) => {
                    *session_id = Some(sid.clone());
                    info!("Session {} created with SDP answer", sid);

                    // Send ready notification (Selkies format)
                    if wire_format == WireFormat::Selkies {
                        let ready = SignalingMessage::ready(
                            sid.clone(),
                            session_manager.config().video_codec.as_str(),
                            "input",
                        );
                        if let Some(payload) = format_signaling_message(&ready, wire_format, state)
                        {
                            let _ = tx.send_timeout(payload, REPLY_TIMEOUT).await;
                        }
                    }

                    // Send ICE gathering complete (no trickle needed with ICE-lite TCP)
                    if wire_format == WireFormat::Selkies {
                        let complete = SignalingMessage::IceComplete {
                            session_id: sid.clone(),
                        };
                        if let Some(payload) =
                            format_signaling_message(&complete, wire_format, state)
                        {
                            let _ = tx.send_timeout(payload, REPLY_TIMEOUT).await;
                        }
                    }

                    let answer = SignalingMessage::answer(answer_sdp, sid);
                    format_signaling_message(&answer, wire_format, state)
                }
                Err(e) => {
                    error!("Failed to create session: {}", e);
                    let error = SignalingMessage::error(
                        "SESSION_ERROR",
                        &e.to_string(),
                        provided_session_id,
                    );
                    format_signaling_message(&error, wire_format, state)
                }
            }
        }

        SignalingMessage::Answer {
            sdp: _,
            session_id: _msg_session_id,
        } => {
            // str0m ICE-lite server doesn't process answers from the browser
            // (we already generated the answer). Log and ignore.
            debug!("Ignoring SDP answer from browser (ICE-lite server)");
            None
        }

        SignalingMessage::IceCandidate {
            candidate,
            sdp_mid: _,
            sdp_mline_index: _,
            session_id: _,
        } => {
            // With ICE-lite, we don't need remote candidates from the browser.
            // The browser will connect to our TCP passive candidate directly.
            debug!(
                "Received browser ICE candidate (ignored in ICE-lite mode): {}",
                &candidate[..candidate.len().min(80)]
            );
            None
        }

        SignalingMessage::KeyframeRequest {
            session_id: msg_session_id,
        } => {
            let target = session_id.as_deref().unwrap_or(&msg_session_id);
            debug!("Keyframe requested for session {}", target);
            state.runtime_settings.request_keyframe();
            None
        }

        SignalingMessage::BitrateRequest {
            session_id: msg_session_id,
            bitrate_kbps,
        } => {
            let target = session_id.as_deref().unwrap_or(&msg_session_id);
            debug!(
                "Bitrate change requested for session {}: {} kbps",
                target, bitrate_kbps
            );
            state.runtime_settings.set_video_bitrate_kbps(bitrate_kbps);
            None
        }

        SignalingMessage::Ping { timestamp } => {
            let pong = SignalingMessage::Pong { timestamp };
            format_signaling_message(&pong, wire_format, state)
        }

        SignalingMessage::Close {
            session_id: msg_session_id,
            reason,
        } => {
            let Some(target) = session_id.take() else {
                return None;
            };
            let _ = msg_session_id;
            info!("Session close requested: {} (reason: {:?})", target, reason);
            session_manager.remove_pending_session(&target).await;
            state.disconnect_connection(&target);
            None
        }

        _ => {
            debug!("Unhandled signaling message type");
            None
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WireFormat {
    Selkies,
    GStreamer,
}

fn handle_gstreamer_control_message(text: &str, wire_format: &mut WireFormat) -> Option<String> {
    let trimmed = text.trim();
    if trimmed.starts_with("HELLO") {
        *wire_format = WireFormat::GStreamer;
        return Some("HELLO".to_string());
    }
    if trimmed.starts_with("SESSION") {
        *wire_format = WireFormat::GStreamer;
        return Some("SESSION_OK".to_string());
    }
    None
}

fn parse_gstreamer_json_message(text: &str) -> Option<SignalingMessage> {
    let value: Value = serde_json::from_str(text).ok()?;
    if let Some(sdp) = value.get("sdp") {
        let sdp_obj = sdp.as_object()?;
        let sdp_type = sdp_obj.get("type")?.as_str()?;
        let sdp_text = sdp_obj.get("sdp")?.as_str()?;
        if sdp_type == "offer" {
            return Some(SignalingMessage::Offer {
                sdp: sdp_text.to_string(),
                session_id: None,
            });
        }
        if sdp_type == "answer" {
            return Some(SignalingMessage::Answer {
                sdp: sdp_text.to_string(),
                session_id: String::default(),
            });
        }
        return None;
    }
    if let Some(ice) = value.get("ice") {
        let ice_obj = ice.as_object()?;
        let candidate = ice_obj.get("candidate")?.as_str()?.to_string();
        let sdp_mid = ice_obj
            .get("sdpMid")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        let sdp_mline_index = ice_obj
            .get("sdpMLineIndex")
            .and_then(|v| v.as_u64())
            .map(|v| v as u16);
        return Some(SignalingMessage::IceCandidate {
            candidate,
            sdp_mid,
            sdp_mline_index,
            session_id: String::new(),
        });
    }
    None
}

fn format_signaling_message(
    message: &SignalingMessage,
    wire_format: WireFormat,
    state: &SharedState,
) -> Option<String> {
    match wire_format {
        WireFormat::Selkies => message.to_json().ok(),
        WireFormat::GStreamer => match message {
            SignalingMessage::Offer { sdp, .. } => {
                Some(json!({ "sdp": { "type": "offer", "sdp": sdp } }).to_string())
            }
            SignalingMessage::Answer { sdp, .. } => {
                // Input can precede the first control-channel clock sample.
                // Use this worker's clock even when the answer crosses a relay.
                Some(
                    json!({
                        "sdp": { "type": "answer", "sdp": sdp },
                        "input_ms": state.uptime().as_millis()
                    })
                    .to_string(),
                )
            }
            SignalingMessage::IceCandidate {
                candidate,
                sdp_mid,
                sdp_mline_index,
                ..
            } => {
                let payload = json!({
                    "ice": {
                        "candidate": candidate,
                        "sdpMid": sdp_mid,
                        "sdpMLineIndex": sdp_mline_index
                    }
                });
                Some(payload.to_string())
            }
            SignalingMessage::IceComplete { .. } => None,
            SignalingMessage::Error { code, message, .. } => {
                Some(format!("ERROR {}: {}", code, message))
            }
            SignalingMessage::Pong { timestamp } => Some(json!({ "pong": timestamp }).to_string()),
            _ => None,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_answer_samples_the_input_clock() {
        let config = crate::config::Config::default();
        let state = SharedState::new(
            config.clone(),
            crate::config::ui::UiConfig::from_env(&config),
            mpsc::unbounded_channel().0,
            Arc::new(crate::runtime_settings::RuntimeSettings::new(&config)),
            None,
            Some(false),
        );
        let answer = SignalingMessage::answer("v=0".into(), "session".into());
        let before = state.uptime().as_millis();
        let text = format_signaling_message(&answer, WireFormat::GStreamer, &state).unwrap();
        let value: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["sdp"], json!({ "type": "answer", "sdp": "v=0" }));
        let stamp = u128::from(value["input_ms"].as_u64().unwrap());
        assert!((before..=state.uptime().as_millis()).contains(&stamp));
        assert_eq!(
            format_signaling_message(&answer, WireFormat::Selkies, &state),
            answer.to_json().ok()
        );
    }

    #[test]
    fn test_signaling_config_default() {
        let config = SignalingConfig::default();
        assert_eq!(config.path, "/webrtc");
        assert_eq!(config.ping_interval_secs, 30);
    }
}
