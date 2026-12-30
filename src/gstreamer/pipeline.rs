//! GStreamer video encoding pipeline
//!
//! Provides a complete pipeline for:
//! - Receiving raw frames from compositor via appsrc
//! - Video encoding (H.264, VP8, VP9)

#![allow(dead_code)]
//! - RTP packetization for WebRTC

use super::{
    encoder::{h264_output_caps, x264_repeat_rate, x264_vbv_ms, EncoderSelection},
    GstError,
};
use crate::config::{HardwareEncoder, VideoCodec, WebRTCConfig};
use crate::webrtc::video_format::required_h264_level;
use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;
use gstreamer_video as gst_video;
use log::{debug, info, warn};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

/// Pipeline state
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PipelineState {
    /// Pipeline is stopped
    Stopped,
    /// Pipeline is starting
    Starting,
    /// Pipeline is running
    Running,
    /// Pipeline is paused
    Paused,
    /// Pipeline encountered an error
    Error,
}

/// Pipeline configuration
#[derive(Debug, Clone)]
pub struct PipelineConfig {
    /// Compositor input dimensions, independent of encoded output.
    pub source_width: u32,
    pub source_height: u32,
    /// Encoded frame width
    pub width: u32,
    /// Frame height
    pub height: u32,
    /// Target framerate
    pub framerate: u32,
    /// Video codec
    pub codec: VideoCodec,
    /// Target bitrate in kbps
    pub bitrate: u32,
    /// Hardware encoder preference
    pub hardware_encoder: HardwareEncoder,
    /// Keyframe interval in frames
    pub keyframe_interval: u32,
    /// Pipeline latency in ms
    pub latency_ms: u32,
}

impl From<&WebRTCConfig> for PipelineConfig {
    fn from(config: &WebRTCConfig) -> Self {
        Self {
            source_width: 1920,
            source_height: 1080,
            width: 1920,
            height: 1080,
            framerate: 30,
            codec: config.video_codec,
            bitrate: config.video_bitrate,
            hardware_encoder: config.hardware_encoder,
            keyframe_interval: config.keyframe_interval,
            latency_ms: config.pipeline_latency_ms,
        }
    }
}

impl Default for PipelineConfig {
    fn default() -> Self {
        Self {
            source_width: 1920,
            source_height: 1080,
            width: 1920,
            height: 1080,
            framerate: 30,
            codec: VideoCodec::H264,
            bitrate: 4000,
            hardware_encoder: HardwareEncoder::Auto,
            keyframe_interval: 60,
            latency_ms: 50,
        }
    }
}

/// RTP packet callback type
pub type RtpCallback = Box<dyn Fn(&[u8], u32, u64) + Send + Sync>;

/// Video pipeline for GStreamer-based encoding
pub struct VideoPipeline {
    pipeline: gst::Pipeline,
    appsrc: gst_app::AppSrc,
    appsink: gst_app::AppSink,
    config: PipelineConfig,
    bitrate: u32,
    vbv_ms: u32,
    state: Arc<AtomicBool>,
    frame_count: Arc<AtomicU64>,
    encoder_element: String,
    reported_caps: AtomicBool,
}

impl VideoPipeline {
    /// Create a new video pipeline with appsrc for compositor frame input
    pub fn new(config: PipelineConfig) -> Result<Self, GstError> {
        let bitrate = config.bitrate;
        Self::with_bitrate(config, bitrate)
    }

    /// Keep the H.264 envelope at the user's target across live rate changes.
    pub fn with_bitrate(config: PipelineConfig, bitrate: u32) -> Result<Self, GstError> {
        gst::init().map_err(|e| GstError::InitFailed(e.to_string()))?;

        let pipeline = gst::Pipeline::new();

        // Create appsrc for receiving raw frames from compositor
        let caps_str = format!(
            "video/x-raw,format=BGRx,width={},height={},framerate={}/1",
            config.source_width, config.source_height, config.framerate
        );
        let caps = caps_str
            .parse::<gst::Caps>()
            .map_err(|e| GstError::PipelineFailed(format!("Invalid caps: {}", e)))?;

        let appsrc = gst_app::AppSrc::builder()
            .name("framesrc")
            .caps(&caps)
            .format(gst::Format::Time)
            .is_live(true)
            .do_timestamp(true)
            .build();

        // videoconvert: BGRx -> I420 for encoder
        let convert = gst::ElementFactory::make("videoconvert")
            .build()
            .map_err(|e| {
                GstError::PipelineFailed(format!("Failed to create videoconvert: {}", e))
            })?;

        let scale = gst::ElementFactory::make("videoscale")
            .property("add-borders", false)
            .build()
            .map_err(|e| GstError::PipelineFailed(format!("Failed to create videoscale: {e}")))?;
        let (encoder, encoder_name, h264_caps) = if config.codec == VideoCodec::H264 {
            let level = required_h264_level(
                config.width,
                config.height,
                config.framerate,
                config.bitrate,
            )
            .ok_or_else(|| {
                GstError::PipelineFailed(
                    "H.264 output exceeds the supported level 5.2 envelope".into(),
                )
            })?;
            EncoderSelection::candidates(config.codec, config.hardware_encoder)
                .find_map(|candidate| {
                    let (encoder, name) = candidate
                        .create_encoder(bitrate, config.keyframe_interval)
                        .ok()?;
                    let caps = h264_output_caps(&name, &encoder, Some(level.name))?;
                    Some((encoder, name, Some(caps)))
                })
                .ok_or_else(|| {
                    GstError::EncoderNotFound(format!(
                        "No compatible H.264 encoder for level {}",
                        level.name
                    ))
                })?
        } else {
            let (encoder, name) = EncoderSelection::select(config.codec, config.hardware_encoder)
                .create_encoder(bitrate, config.keyframe_interval)?;
            (encoder, name, None)
        };
        info!(
            "Using encoder: {} for codec {:?}",
            encoder_name, config.codec
        );

        let payloader = Self::create_payloader(config.codec)?;

        let appsink = gst_app::AppSink::builder()
            .name("rtpsink")
            .sync(false)
            .max_buffers(0)
            .drop(false)
            .build();

        pipeline
            .add_many([
                appsrc.upcast_ref(),
                &convert,
                &scale,
                &encoder,
                &payloader,
                appsink.upcast_ref(),
            ])
            .map_err(|e| GstError::PipelineFailed(format!("Failed to add elements: {}", e)))?;

        // Link: appsrc -> convert -> encoder -> payloader -> appsink
        appsrc
            .upcast_ref::<gst::Element>()
            .link(&convert)
            .map_err(|e| GstError::LinkFailed(format!("appsrc->convert: {}", e)))?;
        // An unconstrained videoconvert can select Y444, causing x264 to emit
        // High 4:4:4 even when SDP negotiated Constrained Baseline. Hardware
        // encoders may prefer NV12; both choices here are 8-bit 4:2:0.
        let raw_caps: gst::Caps = format!(
            "video/x-raw,format=(string){{I420,NV12}},width={},height={}",
            config.width, config.height
        )
        .parse()
        .unwrap();
        convert
            .link(&scale)
            .map_err(|e| GstError::LinkFailed(format!("convert->scale: {e}")))?;
        scale
            .link_filtered(&encoder, &raw_caps)
            .map_err(|e| GstError::LinkFailed(format!("convert->encoder: {}", e)))?;
        if let Some(caps) = h264_caps.as_ref() {
            encoder.link_filtered(&payloader, caps).map_err(|e| {
                GstError::EncoderNotFound(format!("{encoder_name} cannot link with {caps}: {e}"))
            })?;
        } else {
            encoder
                .link(&payloader)
                .map_err(|e| GstError::LinkFailed(format!("encoder->payloader: {e}")))?;
        }
        payloader
            .link(appsink.upcast_ref::<gst::Element>())
            .map_err(|e| GstError::LinkFailed(format!("payloader->appsink: {}", e)))?;

        pipeline.set_latency(gst::ClockTime::from_mseconds(config.latency_ms as u64));

        Ok(Self {
            pipeline,
            appsrc,
            appsink,
            config,
            bitrate,
            vbv_ms: x264_vbv_ms(bitrate, false),
            state: Arc::new(AtomicBool::new(false)),
            frame_count: Arc::new(AtomicU64::new(0)),
            encoder_element: encoder_name,
            reported_caps: AtomicBool::new(false),
        })
    }

    pub(crate) fn payloader(codec: VideoCodec) -> (&'static str, u32) {
        match codec {
            VideoCodec::H264 => ("rtph264pay", 96),
            VideoCodec::VP8 => ("rtpvp8pay", 97),
            VideoCodec::VP9 => ("rtpvp9pay", 98),
            VideoCodec::AV1 => ("rtpav1pay", 99),
        }
    }

    /// Create RTP payloader for the specified codec
    fn create_payloader(codec: VideoCodec) -> Result<gst::Element, GstError> {
        let (element_name, pt) = Self::payloader(codec);
        let mut builder = gst::ElementFactory::make(element_name).property("pt", pt);

        // For H264, ensure SPS/PPS are sent regularly for browser decoders.
        if matches!(codec, VideoCodec::H264) {
            // New and resumed Safari decoders need the parameter sets with
            // every IDR, including after pipeline rebuilds and keyframe requests.
            builder = builder.property("config-interval", -1i32);
        }

        if matches!(codec, VideoCodec::H264) {
            // Keep SPS/PPS as individual NAL units, including for the session's
            // compatibility gate before it starts forwarding a new source.
            builder = builder.property_from_str("aggregate-mode", "none");
        }
        builder.build().map_err(|e| {
            GstError::PipelineFailed(format!("Failed to create {}: {}", element_name, e))
        })
    }

    /// Start the pipeline
    pub fn start(&self) -> Result<(), GstError> {
        info!(
            "Starting GStreamer pipeline with encoder: {}",
            self.encoder_element
        );

        self.pipeline
            .set_state(gst::State::Playing)
            .map_err(|e| GstError::StateChangeFailed(format!("Failed to start pipeline: {}", e)))?;

        self.state.store(true, Ordering::SeqCst);
        Ok(())
    }

    /// Stop the pipeline
    pub fn stop(&self) -> Result<(), GstError> {
        info!("Stopping GStreamer pipeline");

        self.state.store(false, Ordering::SeqCst);

        self.pipeline
            .set_state(gst::State::Null)
            .map_err(|e| GstError::StateChangeFailed(format!("Failed to stop pipeline: {}", e)))?;

        Ok(())
    }

    pub fn frame_queued(&self) -> bool {
        self.appsrc.current_level_bytes() != 0
    }

    /// Push a raw frame (XRGB8888 / BGRx) into the pipeline via appsrc.
    pub fn push_frame(&self, data: &[u8]) -> Result<(), GstError> {
        self.push_picture(&gst::Buffer::from_slice(data.to_vec()))
    }

    /// Share the raw BGRx memory, with a fresh header for appsrc to timestamp
    /// on each pass. Reusing the timestamp would merge pictures in RTP.
    pub fn push_picture(&self, frame: &gst::BufferRef) -> Result<(), GstError> {
        self.appsrc
            .push_buffer(frame.copy())
            .map_err(|e| GstError::PipelineFailed(format!("appsrc push failed: {:?}", e)))?;
        self.frame_count.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    /// Pause the pipeline
    pub fn pause(&self) -> Result<(), GstError> {
        self.pipeline
            .set_state(gst::State::Paused)
            .map_err(|e| GstError::StateChangeFailed(format!("Failed to pause pipeline: {}", e)))?;
        Ok(())
    }

    /// Resume the pipeline
    pub fn resume(&self) -> Result<(), GstError> {
        self.pipeline.set_state(gst::State::Playing).map_err(|e| {
            GstError::StateChangeFailed(format!("Failed to resume pipeline: {}", e))
        })?;
        Ok(())
    }

    /// Check if pipeline is running
    pub fn is_running(&self) -> bool {
        self.state.load(Ordering::SeqCst)
    }

    /// Get the current state
    pub fn state(&self) -> PipelineState {
        let (_, current, _) = self.pipeline.state(gst::ClockTime::from_mseconds(0));
        match current {
            gst::State::Null => PipelineState::Stopped,
            gst::State::Ready => PipelineState::Starting,
            gst::State::Paused => PipelineState::Paused,
            gst::State::Playing => PipelineState::Running,
            _ => PipelineState::Error,
        }
    }

    /// Get the appsink for pulling RTP packets
    pub fn appsink(&self) -> &gst_app::AppSink {
        &self.appsink
    }

    /// Pull a sample from the pipeline (blocking with timeout)
    pub fn pull_sample(&self, _timeout_ms: u64) -> Option<gst::Sample> {
        self.appsink.pull_sample().ok()
    }

    pub fn try_pull_sample(&self) -> Option<gst::Sample> {
        self.try_pull_sample_timeout(0)
    }

    pub fn try_pull_sample_timeout(&self, timeout_ms: u64) -> Option<gst::Sample> {
        let sample = self
            .appsink
            .try_pull_sample(gst::ClockTime::from_mseconds(timeout_ms))?;
        if !self.reported_caps.swap(true, Ordering::Relaxed) {
            info!(
                "Encoded video caps ({}): {:?}",
                self.encoder_element,
                sample.caps()
            );
        }
        Some(sample)
    }

    /// Request a keyframe (IDR)
    pub fn request_keyframe(&self) {
        if let Some(encoder) = self.pipeline.by_name("encoder") {
            // send_event() on an element sends upstream events upstream through sink pads
            let event = gst_video::UpstreamForceKeyUnitEvent::builder()
                .all_headers(true)
                .build();
            if !encoder.send_event(event) {
                warn!("Failed to send force-keyunit event to encoder");
            } else {
                info!("Sent force-keyunit event to encoder for IDR frame");
            }
        } else {
            warn!("No encoder element found for keyframe request");
        }
    }

    pub fn bitrate(&self) -> u32 {
        self.bitrate
    }

    pub fn uses_x264(&self) -> bool {
        self.encoder_element == "x264enc"
    }

    /// False means the new rate needs a pipeline rebuild.
    pub fn set_bitrate(&mut self, kbps: u32) -> bool {
        self.set_video_rate(kbps, false)
    }

    pub fn set_video_rate(&mut self, kbps: u32, fast: bool) -> bool {
        self.set_encoder_rate(kbps, x264_vbv_ms(kbps, fast))
    }

    pub fn set_repeat_rate(&mut self, kbps: u32) -> bool {
        debug_assert!(self.uses_x264());
        let (nominal, vbv_ms) = x264_repeat_rate(kbps, self.config.framerate, self.config.bitrate);
        self.set_encoder_rate(nominal, vbv_ms)
    }

    fn set_encoder_rate(&mut self, kbps: u32, vbv_ms: u32) -> bool {
        let update_vbv = self.uses_x264() && self.vbv_ms != vbv_ms;
        if kbps == self.bitrate && !update_vbv {
            return true;
        }
        let Some(encoder) = self.pipeline.by_name("encoder") else {
            return false;
        };
        if update_vbv {
            encoder.set_property("vbv-buf-capacity", vbv_ms);
            self.vbv_ms = vbv_ms;
            if kbps == self.bitrate {
                return true;
            }
        }
        let (name, value) = match self.encoder_element.as_str() {
            "vp8enc" | "vp9enc" => ("target-bitrate", kbps.saturating_mul(1000)),
            "av1enc" | "rav1enc" => ("target-bitrate", kbps),
            "openh264enc" | "nvv4l2h264enc" => ("bitrate", kbps.saturating_mul(1000)),
            _ => ("bitrate", kbps),
        };
        let Some(property) = encoder.find_property(name) else {
            return false;
        };
        if !property.flags().contains(gst::PARAM_FLAG_MUTABLE_PLAYING) {
            return false;
        }
        if property.value_type() == i32::static_type() {
            encoder.set_property(name, value.min(i32::MAX as u32) as i32);
        } else if property.value_type() == u32::static_type() {
            encoder.set_property(name, value);
        } else {
            return false;
        }
        self.bitrate = kbps;
        debug!("Updated encoder bitrate to {} kbps", kbps);
        true
    }

    /// Get frame count
    pub fn frame_count(&self) -> u64 {
        self.frame_count.load(Ordering::Relaxed)
    }

    /// Get pipeline configuration
    pub fn config(&self) -> &PipelineConfig {
        &self.config
    }

    /// Get the name of the encoder being used
    pub fn encoder_name(&self) -> &str {
        &self.encoder_element
    }
}

impl Drop for VideoPipeline {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_pipeline_config_default() {
        let config = PipelineConfig::default();
        assert_eq!(config.framerate, 30);
        assert_eq!(config.bitrate, 4000);
        assert_eq!(config.codec, VideoCodec::H264);
    }

    #[test]
    fn x264_shrinks_recovery_idrs_while_playing() {
        gst::init().unwrap();
        if gst::ElementFactory::find("x264enc").is_none() {
            return;
        }
        let mut pipeline = VideoPipeline::new(PipelineConfig {
            source_width: 1280,
            source_height: 720,
            width: 1280,
            height: 720,
            framerate: 60,
            bitrate: 8000,
            hardware_encoder: HardwareEncoder::Software,
            ..Default::default()
        })
        .unwrap();
        pipeline.start().unwrap();
        // Repeat a detailed still so the VBV fills between forced IDRs.
        let mut seed = 13u32;
        let frame: Vec<_> = (0..1280 * 720 * 4)
            .map(|_| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                (seed >> 24) as u8
            })
            .collect();
        for i in 0..136 {
            let recovery = i == 45 || i == 135;
            assert!(pipeline.set_video_rate(8000, !recovery));
            if recovery || i == 90 {
                pipeline.request_keyframe();
            }
            pipeline.push_frame(&frame).unwrap();
            let mut packets = vec![];
            loop {
                let sample = pipeline.try_pull_sample_timeout(3000).unwrap();
                let data = sample.buffer().unwrap().map_readable().unwrap();
                packets.push(data.to_vec());
                if crate::webrtc::media_track::rtp_util::is_marker_set(&data) {
                    break;
                }
            }
            let keyframe = crate::webrtc::media_track::is_keyframe(VideoCodec::H264, &packets);
            let size: usize = packets.iter().map(Vec::len).sum();
            if recovery {
                assert!(keyframe && size <= 72 * 1024, "recovery frame {i}: {size}");
            } else if i == 90 {
                assert!(keyframe && size > 72 * 1024, "LAN frame {i}: {size}");
            }
        }
    }

    #[test]
    fn software_h264_emits_420_constrained_baseline_with_parameter_sets() {
        gst::init().unwrap();
        if gst::ElementFactory::find("x264enc").is_none() {
            eprintln!("x264enc unavailable; skipping encoder integration check");
            return;
        }
        let mut pipeline = VideoPipeline::new(PipelineConfig {
            source_width: 640,
            source_height: 480,
            width: 320,
            height: 240,
            framerate: 30,
            bitrate: 1000,
            hardware_encoder: HardwareEncoder::Software,
            keyframe_interval: 1,
            ..Default::default()
        })
        .unwrap();
        pipeline.start().unwrap();
        let frame = gst::Buffer::from_slice(vec![128; 640 * 480 * 4]);
        let mut timestamp = None;
        for i in 0..5 {
            if i == 4 {
                pipeline.request_keyframe();
            }
            let (mut sps, mut pps, mut idr) = (false, false, false);
            pipeline.push_picture(&frame).unwrap();
            let until = std::time::Instant::now() + std::time::Duration::from_secs(3);
            let mut marker = false;
            while std::time::Instant::now() < until && !marker {
                if let Some(sample) = pipeline.try_pull_sample_timeout(100) {
                    let caps = sample.caps().unwrap().structure(0).unwrap();
                    assert_eq!(caps.get::<&str>("encoding-name").unwrap(), "H264");
                    let data = sample.buffer().unwrap().map_readable().unwrap();
                    if crate::webrtc::media_track::rtp_util::is_marker_set(&data) {
                        let ts = crate::webrtc::media_track::rtp_util::get_timestamp(&data);
                        assert_ne!(ts, timestamp, "repeats need a fresh RTP timestamp");
                        timestamp = ts;
                    }
                    let payload = crate::webrtc::media_track::rtp_util::get_payload(&data).unwrap();
                    if payload[0] & 31 == 7 {
                        assert!(crate::webrtc::video_format::constrained_baseline(
                            u32::from_be_bytes([0, payload[1], payload[2], payload[3]])
                        ));
                        assert!(payload[3] <= 30, "SPS must respect the selected level");
                        sps = true;
                    }
                    pps |= payload[0] & 31 == 8;
                    idr |= payload[0] & 31 == 5
                        || (payload[0] & 31 == 28 && payload.len() > 1 && payload[1] & 31 == 5);
                    marker = crate::webrtc::media_track::rtp_util::is_marker_set(&data);
                }
            }
            assert!(marker, "encoder did not produce a complete frame");
            if i == 0 || i == 4 {
                assert!(sps && pps && idr, "every IDR frame must carry SPS/PPS");
            } else {
                assert!(!idr, "x264 must wait for the compositor's request");
            }
        }
        let encoder = pipeline.pipeline.by_name("encoder").unwrap();
        if pipeline.encoder_name() == "x264enc" {
            assert_eq!(x264_vbv_ms(8000, false), 64);
            assert!(pipeline.set_video_rate(1000, true));
            assert_eq!(encoder.property::<u32>("vbv-buf-capacity"), 600);
            assert!(pipeline.set_bitrate(750));
            assert_eq!(encoder.property::<u32>("bitrate"), 750);
            assert_eq!(encoder.property::<u32>("vbv-buf-capacity"), 160);
            assert_eq!(pipeline.config().bitrate, 1000);
        }
        let caps = encoder.static_pad("sink").unwrap().current_caps().unwrap();
        assert_eq!(caps.structure(0).unwrap().get::<i32>("width").unwrap(), 320);
        assert_eq!(
            caps.structure(0).unwrap().get::<i32>("height").unwrap(),
            240
        );
        assert!(matches!(
            caps.structure(0).unwrap().get::<&str>("format").unwrap(),
            "I420" | "NV12"
        ));
    }
}
