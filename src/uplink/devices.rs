//! Host device plumbing for media uplink injection.
//!
//! Microphone audio is injected by playing PCM into a dedicated PulseAudio
//! null sink (`ivnc_mic`) whose monitor source applications use as their
//! microphone. Camera frames are written to a v4l2loopback device. Both are
//! optional host capabilities: when unavailable the uplink degrades to
//! dropping frames instead of failing the session.

use log::{info, warn};
use std::path::Path;
use std::process::Command;
use std::sync::OnceLock;

pub const MIC_SINK: &str = "ivnc_mic";
const CAMERA_LABEL: &str = "iVnc Camera";
static CAMERA_DEVICE: OnceLock<Option<String>> = OnceLock::new();

fn run(cmd: &mut Command) -> Option<std::process::Output> {
    cmd.output()
        .map_err(|e| info!("uplink: {:?} failed to start: {}", cmd, e))
        .ok()
}

fn pactl(args: &[&str]) -> Option<std::process::Output> {
    let mut cmd = Command::new("pactl");
    cmd.args(args);
    run(&mut cmd)
}

fn sinks() -> String {
    pactl(&["list", "short", "sinks"])
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
        .unwrap_or_default()
}

fn sources() -> String {
    pactl(&["list", "short", "sources"])
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
        .unwrap_or_default()
}

/// Ensure the shared virtual microphone sink exists in the PulseAudio server
/// this process uses (the worker-private server inside app workers).
///
/// Returns true when the sink is usable. Best-effort: failure only disables
/// microphone injection, never the session.
pub fn ensure_mic_sink() -> bool {
    if sinks().lines().any(|l| l.split('\t').nth(1) == Some(MIC_SINK)) {
        return true;
    }
    // Workers create the sink in their private pulse.pa. The desktop session
    // relies on this lazy path when its PulseAudio/PipeWire-pulse is running.
    let loaded = pactl(&[
        "load-module",
        "module-null-sink",
        &format!("sink_name={MIC_SINK}"),
        "rate=48000",
        "channels=2",
        "sink_properties=device.description=iVnc_Microphone",
    ])
    .filter(|o| o.status.success())
    .is_some();
    if !loaded {
        info!("uplink: could not load {MIC_SINK} null sink; microphone injection unavailable");
        return false;
    }
    if !sinks().lines().any(|l| l.split('\t').nth(1) == Some(MIC_SINK)) {
        return false;
    }
    // Applications recording from the default source should reach the virtual
    // microphone. Don't steal the default from a real microphone: only take it
    // when the current default is absent or another monitor (a sink output).
    let monitor = format!("{MIC_SINK}.monitor");
    let default_is_mic = sources().lines().any(|l| {
        l.split('\t').nth(1) == Some(monitor.as_str())
    });
    if !default_is_mic {
        let no_real_source = sources()
            .lines()
            .filter_map(|l| l.split('\t').nth(1))
            .all(|name| name.ends_with(".monitor"));
        if no_real_source {
            let _ = pactl(&["set-default-source", &monitor]);
        }
    }
    info!("uplink: virtual microphone sink {MIC_SINK} ready");
    true
}

fn loopback_name_matches(name: &str) -> bool {
    let lower = name.trim().to_lowercase();
    lower.contains("ivnc") || lower.starts_with("dummy video device") || lower.contains("v4l2loopback")
}

fn scan_video_devices() -> Option<String> {
    let sys = Path::new("/sys/class/video4linux");
    let entries = std::fs::read_dir(sys).ok()?;
    let mut found = None;
    for entry in entries.flatten() {
        let dev = entry.file_name().to_string_lossy().to_string();
        if !dev.starts_with("video") {
            continue;
        }
        let name = std::fs::read_to_string(entry.path().join("name")).unwrap_or_default();
        if loopback_name_matches(&name) {
            let path = format!("/dev/{dev}");
            if Path::new(&path).exists() {
                // Prefer the device created with iVnc's own label.
                if name.trim() == CAMERA_LABEL || name.to_lowercase().contains("ivnc") {
                    return Some(path);
                }
                found = found.or(Some(path));
            }
        }
    }
    found
}

fn try_modprobe() {
    for args in [
        vec!["v4l2loopback", "video_nr=10", "card_label=iVnc Camera", "exclusive_caps=1"],
        vec!["v4l2loopback"],
    ] {
        let mut cmd = Command::new("modprobe");
        if cmd.args(&args).output().map(|o| o.status.success()).unwrap_or(false) {
            info!("uplink: loaded v4l2loopback ({})", args.join(" "));
            return;
        }
    }
}

/// Locate the v4l2loopback device camera frames are written to.
///
/// Resolution order: IVNC_CAMERA_DEVICE, an existing loopback device in sysfs,
/// loading the kernel module. Cached process-wide: the module/device landscape
/// does not change at runtime. `None` means camera injection is unavailable
/// and frames are dropped.
pub fn camera_device() -> Option<String> {
    CAMERA_DEVICE
        .get_or_init(|| {
            if let Ok(path) = std::env::var("IVNC_CAMERA_DEVICE") {
                if !path.is_empty() && Path::new(&path).exists() {
                    info!("uplink: using configured camera device {path}");
                    return Some(path);
                }
            }
            if let Some(found) = scan_video_devices() {
                info!("uplink: using v4l2loopback device {found}");
                return Some(found);
            }
            try_modprobe();
            match scan_video_devices() {
                Some(found) => {
                    info!("uplink: using v4l2loopback device {found}");
                    Some(found)
                }
                None => {
                    warn!("uplink: no v4l2loopback device; camera injection unavailable");
                    None
                }
            }
        })
        .clone()
}

/// Reset the cached camera device. Tests only.
#[cfg(test)]
pub fn reset_camera_cache_for_test() {
    let _ = &CAMERA_DEVICE; // OnceLock cannot be reset; kept for API symmetry.
}
