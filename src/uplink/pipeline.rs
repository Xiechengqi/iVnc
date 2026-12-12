//! GStreamer ingest pipelines for client media uplink.
//!
//! Incoming RTP payloads (microphone Opus, camera VP8/H.264) are re-serialized
//! and pushed into appsrc; depayloader/decoder elements turn them into raw
//! media that is written to the virtual microphone sink or the v4l2loopback
//! camera device. A leaky queue after decoding decouples the pushing
//! session thread from the live sinks, so slow rendering never stalls WebRTC.

use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UplinkCodec {
    Opus,
    Vp8,
    H264,
}

impl UplinkCodec {
    pub(super) fn available(self) -> bool {
        let has = |names: &[&str]| names.iter().all(|n| gst::ElementFactory::find(n).is_some());
        has(&["appsrc", "queue"])
            && match self {
                Self::Opus => has(&[
                    "rtpjitterbuffer",
                    "rtpopusdepay",
                    "opusdec",
                    "audioconvert",
                    "audioresample",
                    "pulsesink",
                ]),
                Self::Vp8 | Self::H264 => {
                    has(&[
                        "videoscale",
                        "videoconvert",
                        "videorate",
                        "capsfilter",
                        "v4l2sink",
                    ]) && if self == Self::Vp8 {
                        has(&["rtpvp8depay", "vp8dec"])
                    } else {
                        has(&["rtph264depay", "h264parse"])
                            && (has(&["openh264dec"]) || has(&["avdec_h264"]))
                    }
                }
            }
    }

    pub(super) fn encoding_name(self) -> &'static str {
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
    sink: gst::Element,
    bus: gst::Bus,
    check_output: Option<std::time::Instant>,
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
        q.set_property("max-size-buffers", 4u32);
        q.set_property("max-size-time", 0u64);
        q.set_property("max-size-bytes", 8_388_608u32);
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

        // Smooth packet arrival with the RTP clock. Let PulseAudio pace
        // the PCM, without a second clock correction in GstAudioBaseSink.
        let jitter = element("rtpjitterbuffer")?;
        jitter.set_property("latency", 50u32);
        jitter.set_property("drop-on-latency", true);
        let depay = element("rtpopusdepay")?;
        let queue = leaky_queue()?;
        let decode = element("opusdec")?;
        let convert = element("audioconvert")?;
        let resample = element("audioresample")?;
        let sink = element("pulsesink")?;
        if !sink.has_property("current-device", None) {
            return Err("cannot verify PulseAudio output".into());
        }
        sink.set_property("device", super::devices::MIC_SINK);

        sink.set_property("buffer-time", 60_000i64);
        sink.set_property("sync", false);
        let chain = [&jitter, &depay, &decode, &queue, &convert, &resample, &sink];
        let pipeline = assemble(&appsrc, &chain)?;
        Self::start(pipeline, appsrc, sink)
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
        if depay.has_property("wait-for-keyframe", None) {
            depay.set_property("wait-for-keyframe", true);
        }
        // Browser congestion control can change resolution mid-call.
        // Keep the loopback format stable even while a reader holds it.
        let limit = element("capsfilter")?;
        limit.set_property(
            "caps",
            "video/x-raw,width=(int)[1,1920],height=(int)[1,1080]"
                .parse::<gst::Caps>()
                .map_err(|e| e.to_string())?,
        );
        let scale = element("videoscale")?;
        let convert = element("videoconvert")?;
        // RTP-depayloaded video carries framerate 0/1, which v4l2sink cannot
        // negotiate. videorate plus a fixed-rate caps filter turns the
        // real-time arrival timestamps into a valid camera frame rate.
        let rate = element("videorate")?;
        let rate_caps = element("capsfilter")?;
        rate_caps.set_property(
            "caps",
            "video/x-raw,format=I420,width=640,height=480,pixel-aspect-ratio=1/1,framerate=30/1"
                .parse::<gst::Caps>()
                .map_err(|e| format!("videorate caps: {e}"))?,
        );
        let sink = element("v4l2sink")?;
        sink.set_property("device", device);
        sink.set_property("sync", false);

        let chain: Vec<gst::Element> = match codec {
            UplinkCodec::Vp8 => vec![
                depay,
                element("vp8dec")?,
                limit,
                queue,
                scale,
                convert,
                rate,
                rate_caps,
                sink.clone(),
            ],
            UplinkCodec::H264 => vec![
                depay,
                element("h264parse")?,
                h264_decoder()?,
                limit,
                queue,
                scale,
                convert,
                rate,
                rate_caps,
                sink.clone(),
            ],
            UplinkCodec::Opus => unreachable!(),
        };
        let refs: Vec<&gst::Element> = chain.iter().collect();
        let pipeline = assemble(&appsrc, &refs)?;
        Self::start(pipeline, appsrc, sink)
    }

    fn start(
        pipeline: gst::Pipeline,
        appsrc: gst_app::AppSrc,
        sink: gst::Element,
    ) -> Result<Self, String> {
        let bus = pipeline.bus().ok_or("missing pipeline bus")?;
        if !sink.has_property("stats", None) {
            return Err("GStreamer 1.18 or later required".into());
        }
        let check_output = sink
            .factory()
            .is_some_and(|f| f.name() == "pulsesink")
            .then(std::time::Instant::now);
        let ingest = Self {
            pipeline,
            appsrc,
            sink,
            bus,
            check_output,
        };
        ingest
            .pipeline
            .set_state(gst::State::Playing)
            .map_err(|_| "pipeline start")?;
        Ok(ingest)
    }

    /// Polled throughout the pipeline lifetime, including when no RTP arrives.
    pub fn rendered(&mut self) -> Result<u64, &'static str> {
        while let Some(message) = self.bus.pop() {
            match message.view() {
                gst::MessageView::Error(err) => {
                    return Err(
                        if err
                            .src()
                            .is_some_and(|s| s == self.sink.upcast_ref::<gst::Object>())
                        {
                            "write"
                        } else {
                            "decode"
                        },
                    );
                }
                gst::MessageView::Eos(_) => return Err("ended"),
                _ => {}
            }
        }
        let stats = self.sink.property::<gst::Structure>("stats");
        let count = stats.get::<u64>("rendered").map_err(|_| "write")?;
        // PulseAudio can rescue a stream onto the speakers when its sink
        // disappears. A rising render count alone cannot detect this.
        if count > 0
            && self
                .check_output
                .is_some_and(|at| at <= std::time::Instant::now())
        {
            if self
                .sink
                .property::<Option<String>>("current-device")
                .as_deref()
                != Some(super::devices::MIC_SINK)
            {
                return Err("device");
            }
            self.check_output =
                Some(std::time::Instant::now() + std::time::Duration::from_millis(200));
        }
        Ok(count)
    }

    pub fn push(&self, bytes: Vec<u8>) -> Result<bool, &'static str> {
        // Only the ingest thread produces buffers, so this hard limit holds
        // even when a driver stops consuming. Never block on appsrc.
        if self.appsrc.current_level_bytes() + bytes.len() as u64 > 512 * 1024 {
            return Ok(false);
        }
        self.appsrc
            .push_buffer(gst::Buffer::from_mut_slice(bytes))
            .map_err(|_| "decode")?;
        Ok(true)
    }
}

impl Drop for GstIngest {
    fn drop(&mut self) {
        // Replace the last user frame for already-open loopback readers.
        // Block further user frames upstream of the sink while writing black.
        if self.sink.factory().is_some_and(|f| f.name() == "v4l2sink") {
            if let Some(pad) = self
                .sink
                .static_pad("sink")
                .filter(|p| p.current_caps().is_some())
            {
                if let Some(peer) = pad.peer() {
                    peer.add_probe(gst::PadProbeType::BUFFER, |_, _| gst::PadProbeReturn::Drop);
                    let mut black = vec![128u8; 640 * 480 * 3 / 2];
                    black[..640 * 480].fill(16);
                    for _ in 0..3 {
                        if pad
                            .chain(gst::Buffer::from_mut_slice(black.clone()))
                            .is_err()
                        {
                            break;
                        }
                        std::thread::sleep(std::time::Duration::from_millis(35));
                    }
                }
            }
        }
        // Flush queued user media immediately instead of draining EOS.
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_bus_poll_keeps_detecting_later_errors_and_buffer_overflow() {
        gst::init().unwrap();
        let appsrc = gst_app::AppSrc::builder().is_live(true).build();
        let sink = element("fakesink").unwrap();
        let pipeline = assemble(&appsrc, &[&sink]).unwrap();
        let mut ingest = GstIngest::start(pipeline, appsrc, sink).unwrap();
        assert_eq!(ingest.rendered(), Ok(0));
        assert_eq!(ingest.push(vec![0; 512 * 1024 + 1]), Ok(false));
        std::thread::sleep(std::time::Duration::from_millis(550));
        ingest
            .bus
            .post(
                gst::message::Error::builder(gst::ResourceError::Write, "test write failure")
                    .src(&ingest.sink)
                    .build(),
            )
            .unwrap();
        assert_eq!(ingest.rendered(), Err("write"));
        ingest
            .bus
            .post(
                gst::message::Error::builder(gst::StreamError::Decode, "test decode failure")
                    .src(&ingest.appsrc)
                    .build(),
            )
            .unwrap();
        assert_eq!(ingest.rendered(), Err("decode"));
    }
}
