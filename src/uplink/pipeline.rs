//! GStreamer ingest pipelines for client media uplink.
//!
//! Incoming RTP payloads (microphone Opus, camera VP8/H.264) are re-serialized
//! and pushed into appsrc; depayloader/decoder elements turn them into raw
//! media that is written to the virtual microphone sink or the v4l2loopback
//! camera device. A leaky queue after the depayloader decouples the pushing
//! session thread from the live sinks, so slow rendering never stalls WebRTC.

use super::rtp::serialize_rtp;
use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;
use log::{info, warn};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UplinkCodec {
    Opus,
    Vp8,
    H264,
}

impl UplinkCodec {
    fn encoding_name(self) -> &'static str {
        match self {
            UplinkCodec::Opus => "OPUS",
            UplinkCodec::Vp8 => "VP8",
            UplinkCodec::H264 => "H264",
        }
    }
}

/// One decode+inject pipeline for a single media stream of a session.
pub struct GstIngest {
    pipeline: gst::Pipeline,
    appsrc: gst_app::AppSrc,
    broken: Arc<AtomicBool>,
    pushed: u64,
    codec: UplinkCodec,
}

fn element(name: &str) -> Result<gst::Element, String> {
    gst::ElementFactory::make(name)
        .build()
        .map_err(|e| format!("element {name}: {e}"))
}

fn leaky_queue() -> Result<gst::Element, String> {
    element("queue").map(|q| {
        // downstream: drop old buffers, never block upstream. Enum properties
        // must be set from strings; integer assignment panics in gstreamer-rs.
        q.set_property_from_str("leaky", "downstream");
        q.set_property("max-size-buffers", 12u32);
        q.set_property("max-size-time", 0u64);
        q.set_property("max-size-bytes", 0u32);
        q
    })
}

fn link_chain(chain: &[&gst::Element]) -> Result<(), String> {
    for pair in chain.windows(2) {
        gst::Element::link(pair[0], pair[1])
            .map_err(|e| format!("link {} -> {}: {e}", pair[0].name(), pair[1].name()))?;
    }
    Ok(())
}

/// Pick the first available H.264 decoder, if any.
fn h264_decoder() -> Result<gst::Element, String> {
    for name in ["openh264dec", "avdec_h264"] {
        if let Ok(dec) = element(name) {
            return Ok(dec);
        }
    }
    Err("no H.264 decoder (openh264dec/avdec_h264) available".to_string())
}

fn assemble(
    appsrc: &gst_app::AppSrc,
    chain_after_src: &[&gst::Element],
) -> Result<gst::Pipeline, String> {
    let pipeline = gst::Pipeline::new();
    let appsrc_elem = appsrc.upcast_ref::<gst::Element>();
    pipeline
        .add(appsrc_elem)
        .map_err(|e| format!("pipeline add appsrc: {e}"))?;
    for e in chain_after_src {
        pipeline
            .add(*e)
            .map_err(|err| format!("pipeline add {}: {err}", e.name()))?;
    }
    let mut chain: Vec<&gst::Element> = vec![appsrc_elem];
    chain.extend(chain_after_src.iter().copied());
    link_chain(&chain)?;
    Ok(pipeline)
}

impl GstIngest {
    /// Build the microphone pipeline: RTP/Opus → PCM → ivnc_mic null sink.
    pub fn audio(pt: u8) -> Result<Self, String> {
        let caps: gst::Caps = format!(
            "application/x-rtp,media=audio,payload={},clock-rate=48000,encoding-name=OPUS",
            pt
        )
        .parse()
        .map_err(|e| format!("audio caps: {e}"))?;
        let appsrc = gst_app::AppSrc::builder()
            .caps(&caps)
            .format(gst::Format::Time)
            .is_live(true)
            .do_timestamp(true)
            .build();

        let depay = element("rtpopusdepay")?;
        let queue = leaky_queue()?;
        let decode = element("opusdec")?;
        let convert = element("audioconvert")?;
        let resample = element("audioresample")?;
        let sink = element("pulsesink")?;
        sink.set_property("device", super::devices::MIC_SINK);

        let chain = [&depay, &queue, &decode, &convert, &resample, &sink];
        let pipeline = assemble(&appsrc, &chain)?;
        Self::start(pipeline, appsrc, UplinkCodec::Opus)
    }

    /// Build the camera pipeline: RTP/VP8|H264 → raw video → v4l2loopback.
    pub fn video(pt: u8, codec: UplinkCodec, device: &str) -> Result<Self, String> {
        let caps: gst::Caps = format!(
            "application/x-rtp,media=video,payload={},clock-rate=90000,encoding-name={}",
            pt,
            codec.encoding_name()
        )
        .parse()
        .map_err(|e| format!("video caps: {e}"))?;
        let appsrc = gst_app::AppSrc::builder()
            .caps(&caps)
            .format(gst::Format::Time)
            .is_live(true)
            .do_timestamp(true)
            .build();

        let depay = element(match codec {
            UplinkCodec::Vp8 => "rtpvp8depay",
            UplinkCodec::H264 => "rtph264depay",
            UplinkCodec::Opus => unreachable!(),
        })?;
        let queue = leaky_queue()?;
        let convert = element("videoconvert")?;
        // RTP-depayloaded video carries framerate 0/1, which v4l2sink cannot
        // negotiate. videorate plus a fixed-rate caps filter turns the
        // real-time arrival timestamps into a valid camera frame rate.
        let rate = element("videorate")?;
        let rate_caps = element("capsfilter")?;
        rate_caps.set_property(
            "caps",
            "video/x-raw,framerate=30/1"
                .parse::<gst::Caps>()
                .map_err(|e| format!("videorate caps: {e}"))?,
        );
        let sink = element("v4l2sink")?;
        sink.set_property("device", device);

        let chain: Vec<gst::Element> = match codec {
            UplinkCodec::Vp8 => vec![depay, queue, element("vp8dec")?, convert, rate, rate_caps, sink],
            UplinkCodec::H264 => vec![depay, queue, element("h264parse")?, h264_decoder()?, convert, rate, rate_caps, sink],
            UplinkCodec::Opus => unreachable!(),
        };
        let refs: Vec<&gst::Element> = chain.iter().collect();
        let pipeline = assemble(&appsrc, &refs)?;
        Self::start(pipeline, appsrc, codec)
    }

    fn start(
        pipeline: gst::Pipeline,
        appsrc: gst_app::AppSrc,
        codec: UplinkCodec,
    ) -> Result<Self, String> {
        let broken = Arc::new(AtomicBool::new(false));
        let bus_broken = broken.clone();
        if let Some(bus) = pipeline.bus() {
            std::thread::Builder::new()
                .name("uplink-bus".into())
                .spawn(move || {
                    for message in bus.iter_timed(gst::ClockTime::from_mseconds(500)) {
                        if let gst::MessageView::Error(error) = message.view() {
                            warn!(
                                "uplink pipeline error: {} ({:?})",
                                error.error(),
                                error.debug()
                            );
                            bus_broken.store(true, Ordering::Relaxed);
                        }
                    }
                })
                .ok();
        }
        pipeline
            .set_state(gst::State::Playing)
            .map_err(|e| format!("pipeline start: {e}"))?;
        Ok(Self {
            pipeline,
            appsrc,
            broken,
            pushed: 0,
            codec,
        })
    }

    /// Push one incoming RTP payload. Returns false when the pipeline is dead
    /// and the caller should drop it.
    pub fn push(
        &mut self,
        pt: u8,
        seq: u16,
        timestamp: u32,
        ssrc: u32,
        marker: bool,
        payload: &[u8],
    ) -> bool {
        if self.broken.load(Ordering::Relaxed) {
            return false;
        }
        let bytes = serialize_rtp(pt, seq, timestamp, ssrc, marker, payload);
        let mut buffer = gst::Buffer::with_size(bytes.len()).expect("uplink buffer");
        {
            let buffer_ref = buffer.get_mut().expect("uplink buffer mut");
            buffer_ref
                .copy_from_slice(0, &bytes)
                .expect("uplink buffer copy");
        }
        if self.appsrc.push_buffer(buffer).is_err() {
            return false;
        }
        self.pushed += 1;
        if self.pushed == 1 {
            info!("uplink {:?} pipeline received first packet", self.codec);
        }
        true
    }
}

impl Drop for GstIngest {
    fn drop(&mut self) {
        let _ = self.appsrc.end_of_stream();
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}
