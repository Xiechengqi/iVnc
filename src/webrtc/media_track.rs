//! RTP packet utilities for WebRTC media
//!
//! Provides RTP header parsing helpers used by the str0m RTP mode
//! integration to extract fields from GStreamer-produced RTP packets.

#![allow(dead_code)]

use crate::config::VideoCodec;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;

pub const RECOVERY_INTERVAL: Duration = Duration::from_secs(1);
pub type VideoFrame = Arc<[Vec<u8>]>;

pub struct QueuedFrame {
    pub packets: VideoFrame,
    pub recovery: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Feedback {
    pub blocked: bool,
    /// A partially sent picture or pending TCP writes. Only optional work
    /// waits for these to drain, so a normal write never stalls a redraw.
    pub queued: bool,
    pub limit: Option<u32>,
    pub fast: bool,
}

#[derive(Debug)]
pub struct VideoSender {
    tx: mpsc::Sender<QueuedFrame>,
    pub feedback: Feedback,
    waiting: bool,
    pub skipped: u64,
    pub dropped: u64,
}

impl VideoSender {
    pub fn new(tx: mpsc::Sender<QueuedFrame>) -> Self {
        Self {
            tx,
            feedback: Feedback::default(),
            waiting: false,
            skipped: 0,
            dropped: 0,
        }
    }

    pub fn blocked(&self) -> bool {
        self.feedback.blocked || self.tx.capacity() == 0
    }

    fn needs_small_keyframe(&self) -> bool {
        self.waiting || self.feedback.limit.is_some()
    }

    pub fn send(&mut self, frame: &VideoFrame, keyframe: bool, others_ready: bool) {
        // When the entire encoder is gated, keep the last frame already in
        // the pipeline. Skipping before encode preserves the reference chain.
        self.waiting = (self.waiting && !keyframe)
            || (others_ready && self.blocked())
            || self
                .tx
                .try_send(QueuedFrame {
                    packets: frame.clone(),
                    recovery: keyframe && self.needs_small_keyframe(),
                })
                .is_err();
        if self.waiting && log::log_enabled!(log::Level::Debug) {
            self.dropped += 1;
        }
    }
}

pub struct VideoPlan {
    pub kbps: u32,
    pub fast: bool,
    pub small_keyframes: bool,
    pub blocked: bool,
    pub recover: bool,
    /// A still picture shares the reference chain with every visible viewer.
    pub still_kbps: u32,
    pub can_refine: bool,
}

pub fn video_plan<'a>(
    visible: impl Iterator<Item = (&'a VideoSender, bool, u64)> + Clone,
    target: u32,
    now_ms: u64,
) -> VideoPlan {
    let newest = visible
        .clone()
        .filter(|(_, preview, _)| !preview)
        .map(|(_, _, input)| input)
        .max();
    let active = newest.filter(|&t| t != 0 && now_ms.saturating_sub(t) <= 30_000);
    let mut kbps = target;
    let mut fast = true;
    let mut small_keyframes = false;
    let mut any_visible = false;
    let mut any_ready = false;
    let mut recover = false;
    let mut still_kbps = target;
    let mut can_refine = true;
    for (viewer, preview, input) in visible {
        any_visible = true;
        let limit = viewer.feedback.limit.unwrap_or(target);
        if (!preview || newest.is_none())
            && active.is_none_or(|t| input != 0 && t.saturating_sub(input) <= 3_000)
        {
            kbps = kbps.min(limit);
            fast &= viewer.feedback.fast;
        }
        // The bitrate follows the operator, but every viewer gets the same IDR.
        if !preview && viewer.needs_small_keyframe() {
            small_keyframes = true;
        }
        if !viewer.blocked() {
            any_ready = true;
            recover |= viewer.waiting;
        }
        // Keep the limit even when the viewer is waiting. Its recovery IDR
        // must be charged at this rate before any optional frames follow.
        still_kbps = still_kbps.min(limit);
        can_refine &= !viewer.waiting
            && !viewer.feedback.blocked
            && !viewer.feedback.queued
            && viewer.tx.capacity() == viewer.tx.max_capacity();
    }
    VideoPlan {
        kbps,
        fast: any_visible && fast,
        small_keyframes,
        blocked: any_visible && !any_ready,
        recover,
        still_kbps,
        can_refine: any_visible && can_refine,
    }
}

pub fn is_keyframe(codec: VideoCodec, packets: &[Vec<u8>]) -> bool {
    let mut payloads = packets.iter().filter_map(|pkt| rtp_util::get_payload(pkt));
    if codec == VideoCodec::H264 {
        // rtph264pay uses aggregate-mode=none. An IDR may be fragmented.
        return payloads
            .any(|p| p[0] & 31 == 5 || (p[0] & 31 == 28 && p.get(1).is_some_and(|b| b & 31 == 5)));
    }
    let Some(p) = payloads.next() else {
        return false;
    };
    match codec {
        VideoCodec::VP8 => {
            // Skip the optional VP8 payload descriptor extensions.
            let mut offset = 1;
            if p[0] & 0x80 != 0 {
                let Some(ext) = p.get(1) else { return false };
                offset += 1;
                if ext & 0x80 != 0 {
                    offset += 1 + usize::from(p.get(2).is_some_and(|id| id & 0x80 != 0));
                }
                offset += usize::from(ext & 0x40 != 0) + usize::from(ext & 0x30 != 0);
            }
            p[0] & 0x1f == 0x10 && p.get(offset).is_some_and(|b| b & 1 == 0)
        }
        VideoCodec::VP9 => p[0] & 0x48 == 0x08, // B without P
        VideoCodec::AV1 => p[0] & 0x08 != 0,    // new coded video sequence
        VideoCodec::H264 => unreachable!(),
    }
}

/// GStreamer chooses a new SSRC and timestamp origin on pipeline rebuilds,
/// whereas str0m keeps the negotiated outbound SSRC. Preserve that outbound
/// timeline across resolution/FPS changes (and cached keyframe replay).
#[derive(Default)]
pub(crate) struct VideoRtpClock {
    pub source: Option<u32>,
    source_timestamp: u32,
    timestamp: u32,
    frame_at: Option<std::time::Instant>,
}

impl VideoRtpClock {
    pub fn map(&mut self, source: u32, timestamp: u32, now: std::time::Instant) -> u32 {
        let delta = timestamp.wrapping_sub(self.source_timestamp);
        let step = if self.source.is_none() {
            0
        } else if self.source != Some(source) || delta >= (1 << 31) {
            // New encoder or an older cached frame: advance by wall time,
            // rather than exposing a backwards/random timestamp to the peer.
            self.frame_at.map_or(1, |at| {
                (now.saturating_duration_since(at).as_micros() * 90 / 1000)
                    .clamp(1, u128::from(u32::MAX / 2)) as u32
            })
        } else {
            delta
        };
        if self.source != Some(source) || delta != 0 {
            self.frame_at = Some(now);
        }
        self.timestamp = self.timestamp.wrapping_add(step);
        self.source = Some(source);
        self.source_timestamp = timestamp;
        self.timestamp
    }
}

/// RTP packet parser utilities
pub mod rtp_util {
    /// Extract sequence number from RTP packet
    pub fn get_sequence(packet: &[u8]) -> Option<u16> {
        if packet.len() < 4 {
            return None;
        }
        Some(u16::from_be_bytes([packet[2], packet[3]]))
    }

    /// Extract timestamp from RTP packet
    pub fn get_timestamp(packet: &[u8]) -> Option<u32> {
        if packet.len() < 8 {
            return None;
        }
        Some(u32::from_be_bytes([
            packet[4], packet[5], packet[6], packet[7],
        ]))
    }

    /// Extract SSRC from RTP packet
    pub fn get_ssrc(packet: &[u8]) -> Option<u32> {
        if packet.len() < 12 {
            return None;
        }
        Some(u32::from_be_bytes([
            packet[8], packet[9], packet[10], packet[11],
        ]))
    }

    /// Extract payload type from RTP packet
    pub fn get_payload_type(packet: &[u8]) -> Option<u8> {
        if packet.len() < 2 {
            return None;
        }
        Some(packet[1] & 0x7F)
    }

    /// Check if marker bit is set
    pub fn is_marker_set(packet: &[u8]) -> bool {
        if packet.len() < 2 {
            return false;
        }
        (packet[1] & 0x80) != 0
    }

    /// Get RTP header length (including extensions)
    pub fn header_length(packet: &[u8]) -> Option<usize> {
        if packet.len() < 12 {
            return None;
        }

        let cc = (packet[0] & 0x0F) as usize;
        let mut len = 12 + cc * 4;

        // Check extension bit
        if (packet[0] & 0x10) != 0 {
            if packet.len() < len + 4 {
                return None;
            }
            let ext_len = u16::from_be_bytes([packet[len + 2], packet[len + 3]]) as usize;
            len += 4 + ext_len * 4;
        }

        Some(len)
    }

    /// Get payload data
    pub fn get_payload(packet: &[u8]) -> Option<&[u8]> {
        let header_len = header_length(packet)?;
        if packet.len() > header_len {
            Some(&packet[header_len..])
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::rtp_util::*;
    use super::*;

    #[test]
    fn a_single_click_only_counts_while_close_to_the_drivers_input() {
        let mut guest = VideoSender::new(mpsc::channel(2).0);
        guest.feedback.limit = Some(1500);
        let mut driver = VideoSender::new(mpsc::channel(2).0);
        driver.feedback.fast = true;
        let start = 50_000;
        for second in 0..=40 {
            let now = start + second * 1000;
            let viewers = [(&guest, false, start), (&driver, false, now)];
            let plan = video_plan(viewers.into_iter(), 8000, now);
            assert_eq!(plan.kbps, if second <= 3 { 1500 } else { 8000 });
            assert_eq!(plan.fast, second > 3);
            assert!(plan.small_keyframes);
            assert_eq!(
                video_plan(viewers.into_iter(), 8000, now + 30_001).kbps,
                1500
            );
        }
        let viewers = [(&guest, false, start), (&driver, true, start + 5000)];
        assert_eq!(
            video_plan(viewers.into_iter(), 8000, start + 5000).kbps,
            1500
        );
        guest.feedback.limit = None;
        guest.waiting = true;
        let plan = |preview| {
            video_plan(
                [(&guest, preview, start), (&driver, false, start + 5000)].into_iter(),
                8000,
                start + 5000,
            )
        };
        assert!(plan(false).fast && plan(false).small_keyframes);
        assert!(plan(true).fast && !plan(true).small_keyframes);
    }

    #[test]
    fn only_slow_viewer_drops_and_waits_for_a_complete_keyframe() {
        let (tx, mut rx) = mpsc::channel(1);
        let mut slow = VideoSender::new(tx);
        slow.feedback = Feedback {
            blocked: true,
            queued: false,
            limit: Some(1500),
            fast: false,
        };
        let (tx, _rx) = mpsc::channel(1);
        let fast = VideoSender::new(tx);
        let frame: VideoFrame = vec![vec![1], vec![2]].into();
        let plan = |slow: &VideoSender, input: bool, preview| {
            video_plan(
                [(slow, preview, 0), (&fast, false, u64::from(input))].into_iter(),
                8000,
                1,
            )
        };
        assert_eq!(plan(&slow, true, false).kbps, 8000);
        assert_eq!(plan(&slow, false, true).kbps, 8000);
        assert_eq!(plan(&slow, false, false).kbps, 1500);
        assert!(!plan(&slow, false, false).blocked);
        slow.send(&frame, false, true);
        slow.feedback.blocked = false;
        slow.send(&frame, false, true);
        assert!(rx.try_recv().is_err());
        assert!(plan(&slow, true, false).recover);
        slow.send(&frame, true, true);
        let resumed = rx.try_recv().unwrap();
        assert!(resumed.recovery);
        assert_eq!(resumed.packets, frame);
        assert!(!plan(&slow, true, false).recover);
    }

    #[test]
    fn gating_before_encode_preserves_the_last_in_progress_frame() {
        let (tx, mut rx) = mpsc::channel(1);
        let mut viewer = VideoSender::new(tx);
        let frame: VideoFrame = vec![vec![1], vec![2]].into();
        viewer.feedback.blocked = true;
        let plan = |v: &VideoSender| video_plan([(v, false, 1)].into_iter(), 8000, 1);
        assert!(plan(&viewer).blocked);
        viewer.send(&frame, false, false);
        viewer.feedback.blocked = false;
        assert!(plan(&viewer).blocked);
        let queued = rx.try_recv().unwrap();
        assert!(!queued.recovery);
        assert_eq!(queued.packets, frame);
        assert!(!plan(&viewer).blocked);
        assert!(!plan(&viewer).recover);
    }

    #[test]
    fn optional_passes_require_empty_queues_and_room_for_every_visible_viewer() {
        let (tx, mut rx) = mpsc::channel(2);
        let mut guest = VideoSender::new(tx);
        guest.feedback.limit = Some(1000);
        let (tx, _rx) = mpsc::channel(2);
        let driver = VideoSender::new(tx);
        let plan = |guest: &VideoSender| {
            video_plan(
                [(&driver, false, 10_000), (guest, false, 0)].into_iter(),
                8000,
                10_000,
            )
        };
        assert!(!video_plan(std::iter::empty(), 8000, 0).can_refine);
        assert_eq!(plan(&guest).kbps, 8000);
        assert!(plan(&guest).can_refine);
        assert_eq!(plan(&guest).still_kbps, 1000);
        let frame: VideoFrame = vec![vec![1]].into();
        guest.send(&frame, false, true);
        assert!(!guest.blocked());
        assert!(!plan(&guest).can_refine);
        rx.try_recv().unwrap();
        guest.feedback.queued = true;
        assert!(!guest.blocked());
        assert!(!plan(&guest).can_refine);
        guest.feedback.queued = false;
        guest.feedback.blocked = true;
        assert!(!plan(&guest).blocked);
        assert!(!plan(&guest).can_refine);
        guest.send(&frame, false, true);
        guest.feedback.blocked = false;
        assert!(plan(&guest).recover);
        assert_eq!(plan(&guest).still_kbps, 1000);
        assert!(!plan(&guest).can_refine);
        guest.send(&frame, true, true);
        assert!(rx.try_recv().unwrap().recovery);
        assert!(plan(&guest).can_refine);
        assert_eq!(plan(&guest).still_kbps, 1000);
    }

    #[test]
    fn frame_boundaries_recognize_each_payload_format() {
        let key =
            |codec, payload: &[u8]| is_keyframe(codec, &[[vec![0; 12], payload.to_vec()].concat()]);
        assert!(key(VideoCodec::H264, &[0x7c, 0x85]));
        assert!(!key(VideoCodec::H264, &[0x61]));
        assert!(key(VideoCodec::VP8, &[0x90, 0x80, 0x80, 1, 0]));
        assert!(!key(VideoCodec::VP8, &[0x10, 1]));
        assert!(key(VideoCodec::VP9, &[0x08]));
        assert!(!key(VideoCodec::VP9, &[0x48]));
        assert!(key(VideoCodec::AV1, &[0x08]));
        assert!(!key(VideoCodec::AV1, &[0x10]));
    }

    #[test]
    fn video_timeline_survives_rebuild_replay_and_timestamp_wrap() {
        use std::time::{Duration, Instant};
        let mut clock = super::VideoRtpClock::default();
        let now = Instant::now();
        assert_eq!(clock.map(1, u32::MAX - 1499, now), 0);
        assert_eq!(clock.map(1, 1500, now + Duration::from_millis(33)), 3000);
        assert_eq!(clock.map(1, 1500, now + Duration::from_millis(34)), 3000);
        // A rebuilt pipeline picks an unrelated timestamp base.
        assert_eq!(
            clock.map(2, 900_000_000, now + Duration::from_millis(66)),
            5970
        );
        assert_eq!(
            clock.map(2, 900_003_000, now + Duration::from_millis(99)),
            8970
        );
        // An older keyframe is still sent on a forward-moving timeline.
        assert_eq!(
            clock.map(2, 900_000_000, now + Duration::from_millis(100)),
            9060
        );
        assert_eq!(
            clock.map(2, 900_000_000, now + Duration::from_millis(101)),
            9060
        );
    }

    #[test]
    fn test_rtp_parsing() {
        // Minimal RTP packet: V=2, P=0, X=0, CC=0, M=1, PT=96
        let packet = [
            0x80, 0xE0, // V=2, P=0, X=0, CC=0, M=1, PT=96
            0x00, 0x01, // Sequence number = 1
            0x00, 0x00, 0x00, 0x00, // Timestamp = 0
            0x12, 0x34, 0x56, 0x78, // SSRC
            0x00, 0x01, 0x02, // Payload
        ];

        assert_eq!(get_sequence(&packet), Some(1));
        assert_eq!(get_timestamp(&packet), Some(0));
        assert_eq!(get_ssrc(&packet), Some(0x12345678));
        assert_eq!(get_payload_type(&packet), Some(96));
        assert!(is_marker_set(&packet));
        assert_eq!(header_length(&packet), Some(12));
        assert_eq!(get_payload(&packet), Some(&[0x00, 0x01, 0x02][..]));
    }
}
