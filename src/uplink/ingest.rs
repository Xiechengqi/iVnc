//! Bounded RTP ingress. Device probes, state changes, retries and teardown all
//! run outside the RTC loop. No pipeline is shared by multiple connections.

use super::{
    devices,
    pipeline::{GstIngest, UplinkCodec},
    rtp, Kind, Owner, Reply, UplinkConfig,
};
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    mpsc, Arc,
};
use std::time::{Duration, Instant};
use str0m::rtp::RtpPacket;

const MAX_PACKET: usize = 4096;
const CAPACITY: usize = 128;
const POLL: Duration = Duration::from_millis(40);

#[derive(Default)]
struct Signals {
    granted: AtomicBool,
    stop: AtomicBool,
    done: AtomicBool,
    pli: AtomicBool,
    dropped: AtomicU64,
    queued: AtomicU64,
    peak: AtomicU64,
}

struct Packet {
    codec: UplinkCodec,
    data: Vec<u8>,
    at: Instant,
}

pub(super) struct Handle {
    tx: mpsc::SyncSender<Packet>,
    signals: Arc<Signals>,
    window: Instant,
    bytes: usize,
    frames: usize,
    sequence: Sequence,
}

// Padding consumes sequence numbers but str0m strips its bytes. Depayloaders
// must see consecutive numbers across padding probes and gaps for real loss.
#[derive(Default)]
struct Sequence {
    last: Option<(u32, u16)>,
    padding: u16,
    gap: bool,
}

impl Sequence {
    fn next(&mut self, ssrc: u32, seq: u16, padding: bool) -> Option<(u16, bool)> {
        if let Some((source, previous)) = self.last.replace((ssrc, seq)) {
            if source != ssrc {
                self.padding = 0;
            }
            self.gap |= source != ssrc || previous.wrapping_add(1) != seq;
        }
        if padding {
            self.padding = self.padding.wrapping_add(1);
            return None;
        }
        Some((
            seq.wrapping_sub(self.padding),
            std::mem::take(&mut self.gap),
        ))
    }
}

impl Handle {
    pub(super) fn cancel(&self) {
        self.signals.stop.store(true, Ordering::Release);
    }
    pub(super) fn finished(&self) -> bool {
        self.signals.done.load(Ordering::Acquire)
    }

    pub(super) fn offer(&mut self, packet: RtpPacket, codec: UplinkCodec) -> bool {
        let signals = &self.signals;
        if !signals.granted.load(Ordering::Acquire)
            || signals.stop.load(Ordering::Acquire)
            || self.finished()
        {
            return false;
        }
        if self.window.elapsed() >= Duration::from_secs(1) {
            self.window = Instant::now();
            self.bytes = 0;
            self.frames = 0;
        }
        let video = codec != UplinkCodec::Opus;
        let h = packet.header;
        self.bytes += packet.payload.len() + 12;
        self.frames += usize::from(h.marker);
        let invalid = packet.payload.len() > MAX_PACKET
            || (video && (self.frames > 60 || self.bytes > 1_500_000))
            || (!video && self.bytes > 64_000);
        let Some((seq, gap)) =
            self.sequence
                .next(*h.ssrc, h.sequence_number, packet.payload.is_empty())
        else {
            return false;
        };
        let full = !invalid && {
            let data = rtp::serialize_rtp(
                *h.payload_type,
                seq,
                h.timestamp,
                *h.ssrc,
                h.marker,
                &packet.payload,
            );
            let count = signals.queued.fetch_add(1, Ordering::Relaxed) + 1;
            let full = self
                .tx
                .try_send(Packet {
                    codec,
                    data,
                    at: Instant::now(),
                })
                .is_err();
            if full {
                signals.queued.fetch_sub(1, Ordering::Relaxed);
            } else {
                signals.peak.fetch_max(count, Ordering::Relaxed);
            }
            full
        };
        if invalid || full {
            signals.dropped.fetch_add(1, Ordering::Relaxed);
        }
        video && (invalid || full || gap || signals.pli.swap(false, Ordering::Relaxed))
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        self.cancel();
    }
}

pub(super) fn spawn(
    reply: Reply,
    config: UplinkConfig,
    owner: Owner,
) -> Result<Handle, &'static str> {
    // A slow control channel must still receive the final release/error
    // after later requests have filled all remaining queue slots.
    let completion = reply
        .tx
        .clone()
        .try_reserve_owned()
        .map_err(|_| "control")?;
    let (tx, rx) = mpsc::sync_channel(CAPACITY);
    let signals = Arc::new(Signals::default());
    let handle = Handle {
        tx,
        signals: signals.clone(),
        window: Instant::now(),
        bytes: 0,
        frames: 0,
        sequence: Sequence::default(),
    };
    std::thread::Builder::new()
        .name("uplink-ingest".into())
        .spawn(move || {
            let started = Instant::now();
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                run(&reply, &config, &rx, &signals)
            }))
            .unwrap_or(Err("resource"));
            drop(rx);
            drop(owner);
            signals.done.store(true, Ordering::Release);
            let reason = result.err().unwrap_or("");
            log::info!(
                "uplink {:?} released after {} ms, peak queue {}, drops {}, reason {}",
                reply.kind,
                started.elapsed().as_millis(),
                signals.peak.load(Ordering::Relaxed),
                signals.dropped.load(Ordering::Relaxed),
                reason
            );
            if signals.stop.load(Ordering::Acquire) || reason.is_empty() {
                completion.send(reply.message("released", ""));
            } else {
                completion.send(reply.message("error", reason));
            }
        })
        .map_err(|_| "resource")?;
    Ok(handle)
}

fn run(
    reply: &Reply,
    config: &UplinkConfig,
    rx: &mpsc::Receiver<Packet>,
    signals: &Signals,
) -> Result<(), &'static str> {
    let cancelled =
        || signals.stop.load(Ordering::Acquire) || super::SHUTDOWN.load(Ordering::Acquire);
    if cancelled() {
        return Ok(());
    }
    let audio = reply.kind == Kind::Audio;
    let _mic = if audio {
        Some(devices::Microphone::open().ok_or("device")?)
    } else {
        None
    };
    let camera = if audio {
        None
    } else {
        Some(devices::Camera::open(config)?)
    };
    if cancelled() || !reply.send("granted", "") {
        return Ok(());
    }
    signals.granted.store(true, Ordering::Release);
    let mut pipeline: Option<GstIngest> = None;
    let mut source = None;
    let mut live = false;
    let mut last = Instant::now();
    let mut retries = 0;
    let mut next_poll = last;
    let mut progress = (0, last);
    let mut next_start = last;
    let mut switches = 0;
    while !cancelled() {
        let now = Instant::now();
        if last.elapsed() > Duration::from_secs(if pipeline.is_none() { 8 } else { 4 }) {
            return Err("timeout");
        }
        let step = (|| {
            if now >= next_poll {
                next_poll = now + POLL;
                if let Some(pipe) = &mut pipeline {
                    let count = pipe.rendered()?;
                    if count > progress.0 {
                        progress = (count, now);
                    } else if progress.1.elapsed() > Duration::from_secs(5) {
                        return Err("timeout");
                    } else if !audio && progress.1.elapsed() > Duration::from_millis(700) {
                        signals.pli.store(true, Ordering::Relaxed);
                    }
                    if count > 0 && !live {
                        log::info!(
                            "uplink {} pipeline started, first buffer rendered",
                            if audio { "microphone" } else { "camera" }
                        );
                        if !reply.send("live", "") {
                            return Err("control");
                        }
                        live = true;
                    }
                }
            }
            let packet = match rx.recv_timeout(POLL) {
                Ok(packet) => packet,
                Err(mpsc::RecvTimeoutError::Timeout) => return Ok(()),
                Err(_) => return Err("ended"),
            };
            signals.queued.fetch_sub(1, Ordering::Relaxed);
            if cancelled() {
                return Ok(());
            }
            if packet.at < next_start || packet.at.elapsed() > Duration::from_millis(400) {
                signals.dropped.fetch_add(1, Ordering::Relaxed);
                signals.pli.store(true, Ordering::Relaxed);
                return Ok(());
            }
            last = packet.at;
            let pt = packet.data[1] & 127;
            let key = (
                packet.codec,
                pt,
                u32::from_be_bytes(packet.data[8..12].try_into().unwrap()),
            );
            if source != Some(key) {
                if source.is_some() {
                    switches += 1;
                    if switches > 8 {
                        return Err("limit");
                    }
                    pipeline = None;
                    live = false;
                    signals.pli.store(true, Ordering::Relaxed);
                }
                source = Some(key);
            }
            if pipeline.is_none() {
                if !packet.codec.available() {
                    return Err("plugin");
                }
                log::info!("uplink {:?} first packet ({:?})", reply.kind, packet.codec);
                let pipe = match &camera {
                    None => GstIngest::audio(pt),
                    Some(camera) => GstIngest::video(pt, packet.codec, &camera.path),
                }
                .map_err(|_| "write")?;
                progress = (0, Instant::now());
                pipeline = Some(pipe);
            }
            if !pipeline.as_ref().unwrap().push(packet.data)? {
                signals.dropped.fetch_add(1, Ordering::Relaxed);
                signals.pli.store(true, Ordering::Relaxed);
            }
            Ok(())
        })();
        if let Err(reason) = step {
            if retries >= 2 || !matches!(reason, "write" | "decode" | "ended") {
                return Err(reason);
            }
            retries += 1;
            log::warn!("uplink {:?} {reason}, retry {retries}", reply.kind);
            pipeline = None;
            live = false;
            next_start = Instant::now() + Duration::from_millis(150 * retries);
            signals.pli.store(true, Ordering::Relaxed);
            if !reply.send("retrying", reason) {
                return Err("control");
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn padding_wrap_loss_and_source_changes() {
        let mut seq = Sequence::default();
        assert_eq!(seq.next(1, 65534, false), Some((65534, false)));
        assert_eq!(seq.next(1, 65535, true), None);
        assert_eq!(seq.next(1, 0, true), None);
        assert_eq!(seq.next(1, 1, false), Some((65535, false)));
        assert_eq!(seq.next(1, 3, true), None);
        assert_eq!(seq.next(1, 4, false), Some((1, true)));
        assert_eq!(seq.next(2, 42, false), Some((42, true)));
    }
}
