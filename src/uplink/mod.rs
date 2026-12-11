//! Client media uplink: browser microphone/camera injection.
//!
//! The browser adds sendonly transceivers to every WebRTC session. When the
//! user enables capture, RTP media flows to whichever worker terminates the
//! session. This module decodes it and injects it into that worker's virtual
//! devices: Opus → PulseAudio `ivnc_mic` source, video → v4l2loopback camera.
//!
//! Everything is lazy and best-effort: packets only arrive while the user
//! actively captures, and missing host support (no loopback device, no
//! PulseAudio) degrades to dropped packets instead of session errors.

pub mod devices;
pub mod pipeline;
pub mod rtp;

use log::{info, warn};
use pipeline::{GstIngest, UplinkCodec};
use std::time::Instant;
use str0m::rtp::RtpPacket;

/// Capture stop means the browser simply stops sending. Pipelines idle longer
/// than this are torn down so the camera device does not hold a frozen frame
/// and other sessions can write.
const IDLE_TEARDOWN: std::time::Duration = std::time::Duration::from_millis(2500);

/// Per-session uplink dispatcher. Payload types are learned from the uplink
/// m-lines at negotiation; pipelines are created on the first packet.
pub struct UplinkSession {
    opus_pt: Option<u8>,
    vp8_pt: Option<u8>,
    h264_pt: Option<u8>,
    audio: Option<GstIngest>,
    video: Option<GstIngest>,
    audio_failed: bool,
    video_failed: bool,
    audio_touched: Instant,
    video_touched: Instant,
}

impl UplinkSession {
    pub fn new() -> Self {
        Self {
            opus_pt: None,
            vp8_pt: None,
            h264_pt: None,
            audio: None,
            video: None,
            audio_failed: false,
            video_failed: false,
            audio_touched: Instant::now(),
            video_touched: Instant::now(),
        }
    }

    /// Drop pipelines that stopped receiving media. Called periodically from
    /// the session drive loop; cheap when nothing is active.
    pub fn reap_idle(&mut self) {
        if self.audio.is_some() && self.audio_touched.elapsed() > IDLE_TEARDOWN {
            info!("uplink microphone idle; pipeline released");
            self.audio = None;
        }
        if self.video.is_some() && self.video_touched.elapsed() > IDLE_TEARDOWN {
            info!("uplink camera idle; pipeline released");
            self.video = None;
        }
    }

    pub fn set_opus_pt(&mut self, pt: u8) {
        self.opus_pt = Some(pt);
    }

    pub fn set_video_pts(&mut self, vp8: Option<u8>, h264: Option<u8>) {
        self.vp8_pt = vp8;
        self.h264_pt = h264;
    }

    /// Whether any uplink codec was negotiated. Sessions with browsers that
    /// never offer uplink media skip all handling.
    pub fn active(&self) -> bool {
        self.opus_pt.is_some() || self.vp8_pt.is_some() || self.h264_pt.is_some()
    }

    fn audio_pipeline(&mut self) -> Option<&mut GstIngest> {
        if self.audio.is_none() && !self.audio_failed {
            let pt = self.opus_pt?;
            if !devices::ensure_mic_sink() {
                self.audio_failed = true;
                return None;
            }
            match GstIngest::audio(pt) {
                Ok(ingest) => {
                    info!("uplink microphone pipeline started (pt {})", pt);
                    self.audio = Some(ingest);
                }
                Err(e) => {
                    warn!("uplink microphone pipeline unavailable: {}", e);
                    self.audio_failed = true;
                    return None;
                }
            }
        }
        self.audio.as_mut()
    }

    fn video_pipeline(&mut self, codec: UplinkCodec, pt: u8) -> Option<&mut GstIngest> {
        if self.video.is_none() && !self.video_failed {
            let device = match devices::camera_device() {
                Some(device) => device,
                None => {
                    self.video_failed = true;
                    return None;
                }
            };
            match GstIngest::video(pt, codec, &device) {
                Ok(ingest) => {
                    info!(
                        "uplink camera pipeline started ({:?} pt {} → {})",
                        codec, pt, device
                    );
                    self.video = Some(ingest);
                }
                Err(e) => {
                    warn!("uplink camera pipeline unavailable: {}", e);
                    self.video_failed = true;
                    return None;
                }
            }
        }
        self.video.as_mut()
    }

    /// Dispatch one incoming RTP packet from str0m (rtp_mode `Event::RtpPacket`).
    pub fn handle_rtp(&mut self, packet: &RtpPacket) {
        let pt: u8 = *packet.header.payload_type;
        let seq = packet.header.sequence_number;
        // RtpHeader timestamps are the raw 32-bit values in rtp_mode.
        let timestamp = packet.header.timestamp;
        let ssrc: u32 = *packet.header.ssrc;
        let marker = packet.header.marker;
        let payload = packet.payload.as_slice();

        if Some(pt) == self.opus_pt {
            self.audio_touched = Instant::now();
            let dead = match self.audio_pipeline() {
                Some(pipe) => !pipe.push(pt, seq, timestamp, ssrc, marker, payload),
                None => self.audio_failed,
            };
            if dead {
                self.audio = None;
                self.audio_failed = true;
            }
        } else if Some(pt) == self.vp8_pt {
            self.video_touched = Instant::now();
            let dead = match self.video_pipeline(UplinkCodec::Vp8, pt) {
                Some(pipe) => !pipe.push(pt, seq, timestamp, ssrc, marker, payload),
                None => self.video_failed,
            };
            if dead {
                self.video = None;
                self.video_failed = true;
            }
        } else if Some(pt) == self.h264_pt {
            self.video_touched = Instant::now();
            let dead = match self.video_pipeline(UplinkCodec::H264, pt) {
                Some(pipe) => !pipe.push(pt, seq, timestamp, ssrc, marker, payload),
                None => self.video_failed,
            };
            if dead {
                self.video = None;
                self.video_failed = true;
            }
        }
    }
}

impl Default for UplinkSession {
    fn default() -> Self {
        Self::new()
    }
}
