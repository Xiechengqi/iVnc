//! Per-connection grants and bounded handoff from str0m to the device threads.
//! An input channel belongs to exactly one authenticated connection. The
//! connection itself is the generation boundary for monotonically increasing ids.

pub mod devices;
mod ingest;
mod pipeline;
pub mod rtp;

use crate::config::{CameraMode, UplinkConfig};
use pipeline::UplinkCodec;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use str0m::media::Mid;
use str0m::rtp::RtpPacket;
use tokio::sync::mpsc;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum Kind {
    Audio,
    Video,
}

impl Kind {
    fn allowed(self, policy: &UplinkConfig, remote: bool) -> Result<(), &'static str> {
        if !policy.enabled || (remote && !policy.allow_remote) {
            return Err("policy");
        }
        // A shared window cannot authenticate the person granting access.
        // Until the site request can be attributed, don't capture or route
        // devices to these workers. This covers negotiation and actual starts.
        if crate::remote::worker::launch().is_some_and(|l| l.app.webkit_url().is_some()) {
            return Err("webOrigin");
        }
        match self {
            Self::Audio if !policy.microphone => Err("policy"),
            Self::Video if policy.camera == CameraMode::Off => Err("policy"),
            Self::Video if devices::camera_paths(policy).is_empty() => Err("device"),
            _ => Ok(()),
        }
    }
}

pub fn capabilities(policy: &UplinkConfig, remote: bool) -> serde_json::Value {
    let channel = |kind: Kind, codecs: &[UplinkCodec]| {
        let mut reason = kind.allowed(policy, remote).err();
        let mut supported = Vec::new();
        if reason.is_none() {
            supported.extend(
                codecs
                    .iter()
                    .filter(|c| c.available())
                    .map(|c| c.encoding_name()),
            );
            if supported.is_empty() {
                reason = Some("plugin");
            } else if kind == Kind::Audio && !devices::microphone_ready() {
                reason = Some("device");
                supported.clear();
            }
        }
        json!({"codecs":supported, "reason":reason})
    };
    json!({
        "v":1, "remote": remote, "camera":policy.camera,
        "application":crate::remote::worker::launch().map(|w| &w.app.name),
        "audio":channel(Kind::Audio, &[UplinkCodec::Opus]),
        "video":channel(Kind::Video, &[UplinkCodec::Vp8, UplinkCodec::H264])
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Action {
    Start,
    Stop,
}

#[derive(Deserialize)]
struct Request {
    v: u8,
    kind: Kind,
    id: u64,
    action: Action,
}

#[derive(Clone)]
struct Reply {
    tx: mpsc::Sender<String>,
    kind: Kind,
    id: u64,
}

impl Reply {
    fn message(&self, state: &str, reason: &str) -> String {
        json!({"type":"uplink", "data":{
            "v":1, "kind":self.kind, "id":self.id, "state":state, "reason":reason
        }})
        .to_string()
    }
    fn send(&self, state: &str, reason: &str) -> bool {
        self.tx.try_send(self.message(state, reason)).is_ok()
    }
}

// One writer per kind per application process. The guard moves to the decode
// thread and cannot be reacquired until both pipeline and device are gone.
static AUDIO: AtomicBool = AtomicBool::new(false);
static VIDEO: AtomicBool = AtomicBool::new(false);
static SHUTDOWN: AtomicBool = AtomicBool::new(false);

/// Let device guards restore desktop defaults before the process exits.
pub fn shutdown() {
    SHUTDOWN.store(true, Ordering::Release);
    let deadline = Instant::now() + Duration::from_secs(3);
    while AUDIO.load(Ordering::Acquire) || VIDEO.load(Ordering::Acquire) {
        if Instant::now() >= deadline {
            log::warn!("Timed out releasing uplink devices");
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

struct Owner(&'static AtomicBool);
impl Owner {
    fn take(kind: Kind) -> Option<Self> {
        if SHUTDOWN.load(Ordering::Acquire) {
            return None;
        }
        let flag = match kind {
            Kind::Audio => &AUDIO,
            Kind::Video => &VIDEO,
        };
        flag.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .ok()
            .map(|_| Self(flag))
    }
}
impl Drop for Owner {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

#[derive(Default)]
struct Slot {
    mid: Option<Mid>,
    codecs: Vec<(u8, UplinkCodec)>,
    last_id: u64,
    active_id: u64,
    active: Option<ingest::Handle>,
    last_pli: Option<Instant>,
}

impl Slot {
    fn start(
        &mut self,
        reply: Reply,
        policy: &UplinkConfig,
        remote: bool,
    ) -> Result<(), &'static str> {
        if reply.id <= self.last_id {
            return Err("stale");
        }
        self.last_id = reply.id;
        if self.active.as_ref().is_some_and(|h| !h.finished()) {
            return Err("busy");
        }
        reply.kind.allowed(policy, remote)?;
        if self.mid.is_none() || self.codecs.is_empty() {
            return Err("codec");
        }
        let owner = Owner::take(reply.kind).ok_or("busy")?;
        self.last_pli = None;
        self.active_id = reply.id;
        self.active = Some(ingest::spawn(reply, policy.clone(), owner)?);
        Ok(())
    }

    fn stop(&mut self, reply: &Reply) {
        if reply.id == self.active_id {
            if let Some(handle) = &self.active {
                handle.cancel();
                if !handle.finished() {
                    return;
                }
            }
        }
        // Idempotent stop after a denied or already completed request.
        reply.send("released", "");
    }

    fn packet(&mut self, packet: RtpPacket) -> bool {
        let Some(handle) = self.active.as_mut() else {
            return false;
        };
        let Some((_, codec)) = self
            .codecs
            .iter()
            .find(|(pt, _)| *pt == *packet.header.payload_type)
        else {
            return false;
        };
        if handle.offer(packet, *codec)
            && self
                .last_pli
                .is_none_or(|at| at.elapsed() >= Duration::from_millis(350))
        {
            self.last_pli = Some(Instant::now());
            return true;
        }
        false
    }
}

#[derive(Default)]
pub struct UplinkSession {
    config: Option<UplinkConfig>,
    remote: bool,
    audio: Slot,
    video: Slot,
}

impl UplinkSession {
    pub fn configure(&mut self, config: UplinkConfig, remote: bool) {
        self.cancel();
        self.config = Some(config);
        self.remote = remote;
    }

    pub fn set_audio(&mut self, mid: Mid, pt: u8) {
        self.audio.mid = Some(mid);
        self.audio.codecs = vec![(pt, UplinkCodec::Opus)];
    }

    pub fn set_video(&mut self, mid: Mid, vp8: Option<u8>, h264: Option<u8>) {
        self.video.mid = Some(mid);
        self.video.codecs = vp8
            .map(|p| (p, UplinkCodec::Vp8))
            .into_iter()
            .chain(h264.map(|p| (p, UplinkCodec::H264)))
            .collect();
    }

    pub fn control(&mut self, text: &str, tx: &mpsc::Sender<String>) {
        if text.len() > 256 {
            return;
        }
        let Ok(req) = serde_json::from_str::<Request>(text) else {
            return;
        };
        if req.v != 1 || req.id == 0 {
            return;
        }
        let reply = Reply {
            tx: tx.clone(),
            kind: req.kind,
            id: req.id,
        };
        let slot = match req.kind {
            Kind::Audio => &mut self.audio,
            Kind::Video => &mut self.video,
        };
        match req.action {
            Action::Start => {
                let result = self
                    .config
                    .as_ref()
                    .ok_or("policy")
                    .and_then(|policy| slot.start(reply.clone(), policy, self.remote));
                if let Err(reason) = result {
                    log::debug!("uplink {:?} denied ({reason})", req.kind);
                    reply.send("error", reason);
                }
            }
            Action::Stop => slot.stop(&reply),
        }
    }

    pub fn cancel(&mut self) {
        self.audio.active = None;
        self.video.active = None;
    }

    /// True requests a rate-limited PLI on this exact receive stream.
    pub fn handle_rtp(&mut self, mid: Mid, packet: RtpPacket) -> bool {
        if self.audio.mid == Some(mid) {
            self.audio.packet(packet);
        } else if self.video.mid == Some(mid) {
            return self.video.packet(packet);
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writers_are_exclusive_per_kind_and_recover() {
        let owner = Owner::take(Kind::Audio).unwrap();
        assert!(Owner::take(Kind::Audio).is_none());
        assert!(Owner::take(Kind::Video).is_some());
        drop(owner);
        assert!(Owner::take(Kind::Audio).is_some());
    }

    #[test]
    fn policy_and_negotiation_are_checked_before_accepting_media() {
        let mut session = UplinkSession::default();
        let policy = UplinkConfig {
            allow_remote: false,
            ..Default::default()
        };
        assert_eq!(capabilities(&policy, true)["audio"]["reason"], "policy");
        let (tx, mut rx) = mpsc::channel(4);
        session.configure(policy.clone(), true);
        let start = |id| json!({"v":1,"action":"start","kind":"audio","id":id}).to_string();
        let reason = |msg: String| {
            serde_json::from_str::<serde_json::Value>(&msg).unwrap()["data"]["reason"].clone()
        };
        session.control(&start(1), &tx);
        assert_eq!(reason(rx.try_recv().unwrap()), "policy");
        session.configure(policy, false);
        session.control(&start(1), &tx);
        assert_eq!(reason(rx.try_recv().unwrap()), "stale");
        session.control(&start(2), &tx);
        assert_eq!(reason(rx.try_recv().unwrap()), "codec");
        session.control("{}", &tx);
        assert!(rx.try_recv().is_err());
    }
}
