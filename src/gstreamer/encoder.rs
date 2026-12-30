//! GStreamer encoder selection and configuration
//!
//! Handles automatic detection and selection of hardware/software encoders
//! based on system capabilities.

#![allow(dead_code, unused_imports)]

use super::GstError;
use crate::config::{HardwareEncoder, VideoCodec};
use gstreamer as gst;
use gstreamer::prelude::*;
use log::{debug, warn};

pub(super) fn x264_vbv_ms(kbps: u32, fast: bool) -> u32 {
    // Keep a cold IDR within one ICE-TCP window, even at the full target.
    if fast {
        600
    } else {
        (512_000 / kbps.max(1)).clamp(1, 160)
    }
}

/// x264 replenishes the VBV per frame at the caps FPS, even when pictures
/// are sparse. Give a paced repeat up to 1/12 s worth of bits, subject to
/// the negotiated target. Preserve the tight VBV's *byte* limit.
pub(super) fn x264_repeat_rate(kbps: u32, fps: u32, target: u32) -> (u32, u32) {
    let nominal = (kbps.saturating_mul(fps) / 12).max(kbps).min(target);
    let vbv_ms = kbps.saturating_mul(x264_vbv_ms(kbps, false)) / nominal.max(1);
    (nominal, vbv_ms.max(1))
}

/// Encoder availability information
#[derive(Debug, Clone)]
pub struct EncoderInfo {
    pub name: &'static str,
    pub encoder_type: HardwareEncoder,
    pub codec: VideoCodec,
    pub priority: u8, // Higher = preferred
}

/// Software encoders
const SOFTWARE_ENCODERS: &[EncoderInfo] = &[
    EncoderInfo {
        name: "x264enc",
        encoder_type: HardwareEncoder::Software,
        codec: VideoCodec::H264,
        priority: 50,
    },
    EncoderInfo {
        name: "openh264enc",
        encoder_type: HardwareEncoder::Software,
        codec: VideoCodec::H264,
        priority: 40,
    },
    EncoderInfo {
        name: "vp8enc",
        encoder_type: HardwareEncoder::Software,
        codec: VideoCodec::VP8,
        priority: 50,
    },
    EncoderInfo {
        name: "vp9enc",
        encoder_type: HardwareEncoder::Software,
        codec: VideoCodec::VP9,
        priority: 50,
    },
    EncoderInfo {
        name: "av1enc",
        encoder_type: HardwareEncoder::Software,
        codec: VideoCodec::AV1,
        priority: 50,
    },
    EncoderInfo {
        name: "rav1enc",
        encoder_type: HardwareEncoder::Software,
        codec: VideoCodec::AV1,
        priority: 45,
    },
];

/// VA-API hardware encoders (Intel, AMD)
const VAAPI_ENCODERS: &[EncoderInfo] = &[
    EncoderInfo {
        name: "vaapih264enc",
        encoder_type: HardwareEncoder::Vaapi,
        codec: VideoCodec::H264,
        priority: 90,
    },
    EncoderInfo {
        name: "vaapivp8enc",
        encoder_type: HardwareEncoder::Vaapi,
        codec: VideoCodec::VP8,
        priority: 90,
    },
    EncoderInfo {
        name: "vaapivp9enc",
        encoder_type: HardwareEncoder::Vaapi,
        codec: VideoCodec::VP9,
        priority: 90,
    },
    EncoderInfo {
        name: "vaapiav1enc",
        encoder_type: HardwareEncoder::Vaapi,
        codec: VideoCodec::AV1,
        priority: 90,
    },
];

/// NVIDIA NVENC encoders
const NVENC_ENCODERS: &[EncoderInfo] = &[
    EncoderInfo {
        name: "nvh264enc",
        encoder_type: HardwareEncoder::Nvenc,
        codec: VideoCodec::H264,
        priority: 95,
    },
    EncoderInfo {
        name: "nvv4l2h264enc",
        encoder_type: HardwareEncoder::Nvenc,
        codec: VideoCodec::H264,
        priority: 85,
    },
];

/// Intel Quick Sync encoders
const QSV_ENCODERS: &[EncoderInfo] = &[
    EncoderInfo {
        name: "qsvh264enc",
        encoder_type: HardwareEncoder::Qsv,
        codec: VideoCodec::H264,
        priority: 92,
    },
    EncoderInfo {
        name: "qsvvp9enc",
        encoder_type: HardwareEncoder::Qsv,
        codec: VideoCodec::VP9,
        priority: 92,
    },
    EncoderInfo {
        name: "qsvav1enc",
        encoder_type: HardwareEncoder::Qsv,
        codec: VideoCodec::AV1,
        priority: 92,
    },
];

/// Check if a GStreamer element is available
fn element_available(name: &str) -> bool {
    gst::ElementFactory::find(name).is_some()
}

/// Detect available hardware encoders
pub fn detect_hardware_encoder(codec: VideoCodec) -> Vec<EncoderInfo> {
    let mut available = Vec::new();

    // Check NVENC
    for encoder in NVENC_ENCODERS {
        if encoder.codec == codec && element_available(encoder.name) {
            debug!("Found NVENC encoder: {}", encoder.name);
            available.push(encoder.clone());
        }
    }

    // Check QSV
    for encoder in QSV_ENCODERS {
        if encoder.codec == codec && element_available(encoder.name) {
            debug!("Found QSV encoder: {}", encoder.name);
            available.push(encoder.clone());
        }
    }

    // Check VA-API
    for encoder in VAAPI_ENCODERS {
        if encoder.codec == codec && element_available(encoder.name) {
            debug!("Found VA-API encoder: {}", encoder.name);
            available.push(encoder.clone());
        }
    }

    // Check software encoders
    for encoder in SOFTWARE_ENCODERS {
        if encoder.codec == codec && element_available(encoder.name) {
            debug!("Found software encoder: {}", encoder.name);
            available.push(encoder.clone());
        }
    }

    // Sort by priority (highest first)
    available.sort_by(|a, b| b.priority.cmp(&a.priority));

    available
}

fn h264_caps(profile: &str, level: Option<&str>) -> gst::Caps {
    let caps = gst::Caps::builder("video/x-h264").field("profile", profile);
    match level {
        Some(level) => caps.field("level", level).build(),
        None => caps.build(),
    }
}

/// Return the caps to link to the payloader. Startup probes the same profiles
/// before the output dimensions and rate determine the required level.
pub(crate) fn h264_output_caps(
    factory: &str,
    encoder: &gst::Element,
    level: Option<&str>,
) -> Option<gst::Caps> {
    let src = encoder.static_pad("src")?;
    let constrained = h264_caps("constrained-baseline", level);
    if !src.query_caps(Some(&constrained)).is_empty() {
        return Some(constrained);
    }

    // GStreamer 1.18's openh264enc advertises baseline even though the SPS
    // carries Constrained Baseline. WebRTC checks the actual SPS and level.
    if factory != "openh264enc" {
        return None;
    }
    let baseline = h264_caps("baseline", level);
    if !src.query_caps(Some(&baseline)).is_empty() {
        return Some(baseline);
    }
    // Only omit a rejected level field if the pad exposes no level constraint.
    level?;
    let profile = h264_caps("baseline", None);
    let advertised = src.query_caps(Some(&profile));
    advertised
        .iter()
        .any(|s| !s.has_field("level"))
        .then_some(profile)
}

/// Encoder selection result
pub struct EncoderSelection {
    pub info: EncoderInfo,
}

impl EncoderSelection {
    /// Keep priority order within the requested type and among alternatives.
    pub(super) fn candidates(
        codec: VideoCodec,
        hw_pref: HardwareEncoder,
    ) -> impl Iterator<Item = Self> {
        let mut available = detect_hardware_encoder(codec);
        if hw_pref != HardwareEncoder::Auto {
            available.sort_by_key(|info| info.encoder_type != hw_pref);
            if !available.iter().any(|info| info.encoder_type == hw_pref) {
                warn!("Requested encoder type {hw_pref:?} not available, using best alternative");
            }
        }
        available.into_iter().map(|info| Self { info })
    }

    /// Select the best encoder for the given codec and hardware preference.
    pub fn select(codec: VideoCodec, hw_pref: HardwareEncoder) -> Self {
        Self::candidates(codec, hw_pref).next().unwrap_or_else(|| {
            let info = SOFTWARE_ENCODERS
                .iter()
                .find(|info| info.codec == codec)
                .unwrap()
                .clone();
            warn!("No encoder found for {codec:?}, will try {}", info.name);
            Self { info }
        })
    }

    /// Create the GStreamer encoder element with appropriate settings
    pub fn create_encoder(
        &self,
        bitrate_kbps: u32,
        keyframe_interval: u32,
    ) -> Result<(gst::Element, String), GstError> {
        let encoder = match self.info.name {
            // Software H.264 (x264)
            "x264enc" => gst::ElementFactory::make("x264enc")
                .name("encoder")
                .property_from_str("tune", "zerolatency")
                .property_from_str("speed-preset", "veryfast")
                // Respect the negotiated level's bitrate limit as well as its
                // dimensions/FPS; unconstrained CQP can exceed that envelope.
                .property_from_str("pass", "cbr")
                .property("vbv-buf-capacity", x264_vbv_ms(bitrate_kbps, false))
                .property("bitrate", bitrate_kbps)
                // X264_KEYINT_MAX_INFINITE. Zero selects an automatic GOP.
                // The compositor schedules IDRs with force-key-unit when the
                // picture and the current delivery budget justify one.
                .property("key-int-max", i32::MAX as u32)
                .property("option-string", "scenecut=0")
                .property("threads", 4u32)
                .property("b-adapt", false)
                .property("bframes", 0u32)
                .property("sliced-threads", true)
                .build(),

            // OpenH264
            "openh264enc" => {
                let elem = gst::ElementFactory::make("openh264enc")
                    .name("encoder")
                    .property("bitrate", bitrate_kbps * 1000) // bps
                    .property("gop-size", keyframe_interval)
                    .build();
                // Try setting optional screen-content properties (may not exist on older versions)
                if let Ok(ref e) = elem {
                    let try_set = |name: &str, val: &str| {
                        if e.find_property(name).is_some() {
                            e.set_property_from_str(name, val);
                        } else {
                            debug!("openh264enc: property '{}' not available, skipping", name);
                        }
                    };
                    let try_set_bool = |name: &str, val: bool| {
                        if e.find_property(name).is_some() {
                            e.set_property(name, val);
                        } else {
                            debug!("openh264enc: property '{}' not available, skipping", name);
                        }
                    };
                    try_set("usage-type", "screen");
                    try_set("complexity", "high");
                    try_set("rate-control", "bitrate");
                    try_set_bool("adaptive-quantization", true);
                    try_set_bool("background-detection", true);
                    try_set_bool("scene-change-detection", true);
                    try_set("slice-mode", "auto");
                }
                elem
            }

            // VP8 software
            "vp8enc" => {
                gst::ElementFactory::make("vp8enc")
                    .name("encoder")
                    .property(
                        "target-bitrate",
                        bitrate_kbps.saturating_mul(1000).min(i32::MAX as u32) as i32,
                    )
                    .property("keyframe-max-dist", keyframe_interval as i32)
                    .property("deadline", 1i64) // Realtime
                    .property("cpu-used", 8i32) // Faster encoding
                    .property("threads", 4i32)
                    .build()
            }

            // VP9 software
            // A static desktop may submit only one frame. libvpx's default
            // 25-frame lookahead would withhold the first keyframe.
            "vp9enc" => gst::ElementFactory::make("vp9enc")
                .property("lag-in-frames", 0i32)
                .name("encoder")
                .property(
                    "target-bitrate",
                    bitrate_kbps.saturating_mul(1000).min(i32::MAX as u32) as i32,
                )
                .property("keyframe-max-dist", keyframe_interval as i32)
                .property("deadline", 1i64)
                .property("cpu-used", 8i32)
                .property("threads", 4i32)
                .build(),

            // AV1 software
            "av1enc" | "rav1enc" => gst::ElementFactory::make(self.info.name)
                .name("encoder")
                .property("target-bitrate", bitrate_kbps)
                .build(),

            // VA-API H.264
            "vaapih264enc" => {
                gst::ElementFactory::make("vaapih264enc")
                    .name("encoder")
                    .property("bitrate", bitrate_kbps)
                    .property("keyframe-period", keyframe_interval)
                    .property("rate-control", 2u32) // VBR
                    .property("tune", 3u32) // Low-latency
                    .build()
            }

            // VA-API VP8/VP9
            "vaapivp8enc" | "vaapivp9enc" => gst::ElementFactory::make(self.info.name)
                .name("encoder")
                .property("bitrate", bitrate_kbps)
                .property("keyframe-period", keyframe_interval)
                .build(),

            // VA-API AV1
            "vaapiav1enc" => gst::ElementFactory::make("vaapiav1enc")
                .name("encoder")
                .property("bitrate", bitrate_kbps)
                .build(),

            // NVIDIA NVENC H.264
            "nvh264enc" => {
                gst::ElementFactory::make("nvh264enc")
                    .name("encoder")
                    .property("bitrate", bitrate_kbps)
                    .property("gop-size", keyframe_interval as i32)
                    .property_from_str("preset", "low-latency-hq")
                    .property("zerolatency", true)
                    .property("rc-mode", 2i32) // VBR
                    .build()
            }

            // NVIDIA V4L2 H.264
            "nvv4l2h264enc" => gst::ElementFactory::make("nvv4l2h264enc")
                .name("encoder")
                .property("bitrate", bitrate_kbps * 1000)
                .property("iframeinterval", keyframe_interval)
                .build(),

            // Intel QSV H.264
            "qsvh264enc" => gst::ElementFactory::make("qsvh264enc")
                .name("encoder")
                .property("bitrate", bitrate_kbps)
                .property("gop-size", keyframe_interval)
                .property("low-latency", true)
                .build(),

            // Intel QSV VP9/AV1
            "qsvvp9enc" | "qsvav1enc" => gst::ElementFactory::make(self.info.name)
                .name("encoder")
                .property("bitrate", bitrate_kbps)
                .property("gop-size", keyframe_interval)
                .build(),

            _ => {
                return Err(GstError::EncoderNotFound(format!(
                    "Unknown encoder: {}",
                    self.info.name
                )));
            }
        };

        let encoder = encoder.map_err(|e| {
            GstError::EncoderNotFound(format!(
                "Failed to create encoder '{}': {}",
                self.info.name, e
            ))
        })?;

        Ok((encoder, self.info.name.to_string()))
    }
}

/// Get a list of all available encoders for diagnostics
pub fn list_available_encoders() -> Vec<(String, VideoCodec, HardwareEncoder)> {
    let mut result = Vec::new();

    for codec in [
        VideoCodec::H264,
        VideoCodec::VP8,
        VideoCodec::VP9,
        VideoCodec::AV1,
    ] {
        for encoder in detect_hardware_encoder(codec) {
            result.push((
                encoder.name.to_string(),
                encoder.codec,
                encoder.encoder_type,
            ));
        }
    }

    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paced_repeats_keep_the_tight_vbv_byte_limit_and_negotiated_ceiling() {
        assert_eq!(x264_repeat_rate(1000, 60, 8000), (5000, 32));
        assert_eq!(x264_repeat_rate(1600, 60, 8000), (8000, 32));
        assert_eq!(x264_repeat_rate(8000, 60, 8000), (8000, 64));
        for fps in [1, 15, 30, 60, 120] {
            for kbps in [64, 500, 1000, 1500, 3250, 8000] {
                let (nominal, vbv) = x264_repeat_rate(kbps, fps, 8000);
                assert!((kbps..=8000).contains(&nominal));
                assert!(vbv * nominal <= x264_vbv_ms(kbps, false) * kbps);
            }
        }
    }

    #[test]
    fn only_openh264_can_use_baseline_caps_for_constrained_output() {
        gst::init().unwrap();
        let encoder = gst::ElementFactory::make("capsfilter").build().unwrap();
        let choose = |name, level| h264_output_caps(name, &encoder, level);
        for level in [None, Some("3.1")] {
            encoder.set_property("caps", h264_caps("baseline", None));
            assert_eq!(
                choose("openh264enc", level),
                Some(h264_caps("baseline", level))
            );
            assert!(choose("x264enc", level).is_none());
            assert!(choose("nvh264enc", level).is_none());

            let both = "video/x-h264,profile=(string){baseline,constrained-baseline}"
                .parse::<gst::Caps>()
                .unwrap();
            encoder.set_property("caps", both);
            for name in ["openh264enc", "x264enc"] {
                assert_eq!(
                    choose(name, level),
                    Some(h264_caps("constrained-baseline", level))
                );
            }

            encoder.set_property("caps", h264_caps("main", None));
            assert!(choose("openh264enc", level).is_none());
        }
    }

    #[test]
    fn h264_caps_respect_explicit_level_constraints() {
        gst::init().unwrap();
        let encoder = gst::ElementFactory::make("capsfilter").build().unwrap();
        for profile in ["baseline", "constrained-baseline"] {
            let caps = h264_caps(profile, Some("3.1"));
            encoder.set_property("caps", &caps);
            assert_eq!(
                h264_output_caps("openh264enc", &encoder, Some("3.1")),
                Some(caps)
            );
            assert!(h264_output_caps("openh264enc", &encoder, Some("4")).is_none());
            assert!(h264_output_caps("x264enc", &encoder, Some("4")).is_none());
        }
    }

    #[test]
    fn test_encoder_selection_fallback() {
        // This test may fail if GStreamer is not initialized
        if gst::init().is_err() {
            return;
        }

        let selection = EncoderSelection::select(VideoCodec::H264, HardwareEncoder::Auto);
        // Should at least fall back to x264enc or similar
        assert!(!selection.info.name.is_empty());
    }
}
