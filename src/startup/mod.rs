//! Checks that require a working dynamic loader and a configured codec.
use crate::config::VideoCodec;
use crate::gstreamer::{
    encoder::{detect_hardware_encoder, h264_output_caps},
    VideoPipeline,
};
use ::gstreamer as gst;
use std::{error::Error, fmt};

#[derive(Debug)]
pub struct Diagnostic(String);

impl fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Error for Diagnostic {}

pub fn check_runtime_deps(codec: VideoCodec, self_test: bool) -> Result<(), Box<dyn Error>> {
    gst::init().map_err(|e| format!("Failed to initialize GStreamer: {e}"))?;
    // AppSrc and AppSink are built directly from libgstapp. link_filtered
    // inserts capsfilter. Only probe factories used by this pipeline.
    let missing: Vec<_> = [
        "videoconvert",
        "videoscale",
        "capsfilter",
        VideoPipeline::payloader(codec).0,
    ]
    .into_iter()
    .filter(|name| gst::ElementFactory::find(name).is_none())
    .collect();
    let encoders = detect_hardware_encoder(codec);
    let no_encoder = if codec == VideoCodec::H264 {
        !encoders.iter().any(|info| {
            gst::ElementFactory::make(info.name)
                .build()
                .is_ok_and(|encoder| h264_output_caps(info.name, &encoder, None).is_some())
        })
    } else {
        encoders.is_empty()
    };
    if no_encoder || !missing.is_empty() {
        return Err(message(
            Some(&missing.join(" ")),
            no_encoder.then_some(codec),
            self_test,
        ));
    }
    Ok(())
}

#[cfg(ivnc_startup)]
pub fn message(elements: Option<&str>, codec: Option<VideoCodec>, compact: bool) -> Box<dyn Error> {
    use std::ffi::{c_char, CString};
    use std::os::unix::ffi::OsStrExt;

    unsafe extern "C" {
        fn ivnc_runtime_message(
            text: *mut u8,
            cap: usize,
            env: *const *const c_char,
            glibc: *const c_char,
            elements: *const c_char,
            codec: *const c_char,
            compact: i32,
        ) -> usize;
    }
    let locale = ["LC_ALL", "LC_MESSAGES", "LANG"].map(|name| {
        let mut pair = format!("{name}=").into_bytes();
        if let Some(v) = std::env::var_os(name) {
            pair.extend(v.as_bytes());
        }
        CString::new(pair).unwrap()
    });
    let env = [
        locale[0].as_ptr(),
        locale[1].as_ptr(),
        locale[2].as_ptr(),
        std::ptr::null(),
    ];
    let elements = elements.map(|v| CString::new(v).unwrap());
    let codec = codec.map(|v| match v {
        VideoCodec::H264 => c"H.264",
        VideoCodec::VP8 => c"VP8",
        VideoCodec::VP9 => c"VP9",
        VideoCodec::AV1 => c"AV1",
    });
    let mut text = [0; 4096];
    // SAFETY: all strings and the env vector are NUL-terminated, live for
    // the call, and the formatter writes at most text.len() bytes.
    let len = unsafe {
        ivnc_runtime_message(
            text.as_mut_ptr(),
            text.len(),
            env.as_ptr(),
            libc::gnu_get_libc_version(),
            elements.as_ref().map_or(std::ptr::null(), |s| s.as_ptr()),
            codec.map_or(std::ptr::null(), |s| s.as_ptr()),
            compact.into(),
        )
    };
    Box::new(Diagnostic(
        String::from_utf8_lossy(&text[..len]).into_owned(),
    ))
}

#[cfg(not(ivnc_startup))]
pub fn message(elements: Option<&str>, codec: Option<VideoCodec>, _: bool) -> Box<dyn Error> {
    let Some(elements) = elements else {
        return "Independent applications have no sound because the pulseaudio program is missing."
            .into();
    };
    let encoder = codec.map_or_else(String::new, |c| format!(" {c:?} encoder"));
    format!("Missing GStreamer plugins: {elements}{encoder}").into()
}
