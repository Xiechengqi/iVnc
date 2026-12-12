//! Device ownership stays at the source instance. Never load kernel modules or
//! select an unrelated camera in response to browser traffic.

use crate::config::{CameraMode, UplinkConfig};
use std::ffi::CString;
use std::fs::{self, File, OpenOptions};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileTypeExt, OpenOptionsExt};
use std::process::Command;

pub const MIC_SINK: &str = "ivnc_mic";
pub const MIC_SOURCE: &str = "ivnc_input";

fn pactl(args: &[&str]) -> Option<String> {
    let output = Command::new("timeout")
        .args(["-k", "1", "2", "pactl"])
        .args(args)
        .env_remove("PULSE_SOURCE")
        .env("LC_ALL", "C")
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn listed(list: &str, name: &str) -> bool {
    list.lines()
        .any(|s| s.split_whitespace().nth(1) == Some(name))
}

#[derive(Clone, Copy)]
enum Module {
    Sink,
    Source,
}

impl Module {
    fn matches(self, modules: &str, id: Option<u32>) -> bool {
        modules.lines().any(|line| {
            let mut fields = line.split_whitespace();
            let Some(index) = fields.next().and_then(|s| s.parse::<u32>().ok()) else {
                return false;
            };
            if id.is_some_and(|expected| index != expected) {
                return false;
            }
            let name = fields.next();
            let has = |arg: &str| fields.clone().any(|s| s == arg);
            match self {
                Self::Sink => name == Some("module-null-sink") && has("sink_name=ivnc_mic"),
                Self::Source => {
                    name == Some("module-remap-source")
                        && has("master=ivnc_mic.monitor")
                        && has("source_name=ivnc_input")
                }
            }
        })
    }
}

/// Worker modules live with their private server. Only undo desktop changes
/// that this writer made, and respect later user changes to the default.
#[derive(Default)]
pub struct Microphone {
    owned: Vec<(u32, Module)>,
    previous: Option<String>,
}

impl Microphone {
    pub fn open() -> Option<Self> {
        let mut mic = Self::default();
        let sinks = pactl(&["list", "short", "sinks"])?;
        let sources = pactl(&["list", "short", "sources"])?;
        let previous = pactl(&["get-default-source"]);
        let worker = crate::remote::worker::is_worker();
        if !listed(&sinks, MIC_SINK) {
            if worker {
                return None;
            }
            mic.load(
                Module::Sink,
                &[
                    "module-null-sink",
                    "sink_name=ivnc_mic",
                    "rate=48000",
                    "channels=2",
                    "sink_properties=device.description=iVnc_Microphone",
                ],
            )?;
        }
        if !listed(&sources, MIC_SOURCE) {
            if worker {
                return None;
            }
            mic.load(
                Module::Source,
                &[
                    "module-remap-source",
                    "master=ivnc_mic.monitor",
                    "source_name=ivnc_input",
                    "source_properties=device.description=iVnc_Microphone",
                ],
            )?;
        }
        let modules = pactl(&["list", "short", "modules"])?;
        if !Module::Sink.matches(&modules, None)
            || !Module::Source.matches(&modules, None)
            || !listed(&pactl(&["list", "short", "sources"])?, MIC_SOURCE)
            || !listed(&pactl(&["list", "short", "sinks"])?, MIC_SINK)
        {
            return None;
        }
        if !worker
            && previous.as_deref().is_none_or(|s| s.ends_with(".monitor"))
            && sources
                .lines()
                .filter_map(|s| s.split_whitespace().nth(1))
                .all(|s| s == MIC_SOURCE || s.ends_with(".monitor"))
        {
            pactl(&["set-default-source", MIC_SOURCE])?;
            mic.previous = previous;
        }
        Some(mic)
    }

    fn load(&mut self, module: Module, args: &[&str]) -> Option<()> {
        let mut params = vec!["load-module"];
        params.extend_from_slice(args);
        self.owned.push((pactl(&params)?.parse().ok()?, module));
        Some(())
    }
}

impl Drop for Microphone {
    fn drop(&mut self) {
        if let Some(previous) = &self.previous {
            if pactl(&["get-default-source"]).as_deref() == Some(MIC_SOURCE) {
                pactl(&["set-default-source", previous]);
            }
        }
        if self.owned.is_empty() {
            return;
        }
        // A restarted audio service can reuse a module index for a different
        // device. Never unload an unrelated module by its index alone.
        if let Some(modules) = pactl(&["list", "short", "modules"]) {
            for &(id, module) in self.owned.iter().rev() {
                if module.matches(&modules, Some(id)) {
                    pactl(&["unload-module", &id.to_string()]);
                }
            }
        }
    }
}

pub fn microphone_ready() -> bool {
    if crate::remote::worker::is_worker() {
        return pactl(&["list", "short", "sources"]).is_some_and(|s| listed(&s, MIC_SOURCE));
    }
    pactl(&["info"]).is_some()
}

fn node(path: &str) -> Option<&str> {
    let dev = path.strip_prefix("/dev/")?;
    let number = dev.strip_prefix("video")?;
    (!number.is_empty() && number.bytes().all(|b| b.is_ascii_digit())).then_some(dev)
}

fn loopback(path: &str, require_output: bool) -> bool {
    if node(path).is_none()
        || !fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_char_device())
    {
        return false;
    }
    let Ok(fd) = OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
    else {
        return false;
    };
    // Linux videodev2.h, VIDIOC_QUERYCAP, struct v4l2_capability (104 bytes).
    let mut cap = [0u8; 104];
    if unsafe { libc::ioctl(fd.as_raw_fd(), 0x8068_5600, cap.as_mut_ptr()) } != 0
        || !cap.starts_with(b"v4l2 loopback\0")
    {
        return false;
    }
    let mut capabilities = u32::from_ne_bytes(cap[84..88].try_into().unwrap());
    if capabilities & 0x8000_0000 != 0 {
        // V4L2_CAP_DEVICE_CAPS: the driver-wide set can include functions
        // that this node currently lacks, especially with exclusive_caps.
        capabilities = u32::from_ne_bytes(cap[88..92].try_into().unwrap());
    }
    !require_output || capabilities & 2 != 0 // V4L2_CAP_VIDEO_OUTPUT
}

fn private_mounts() -> bool {
    // Always called before starting the process's threads. Never propagate
    // a bind mount or an unmount back into the host's namespace.
    unsafe {
        libc::unshare(libc::CLONE_NEWNS) == 0
            && libc::mount(
                std::ptr::null(),
                c"/".as_ptr(),
                std::ptr::null(),
                libc::MS_REC | libc::MS_PRIVATE,
                std::ptr::null(),
            ) == 0
    }
}

/// The manager, desktop helpers and *all* supervisors inherit the masked
/// namespace. A worker can uncover just its reserved device in a private copy.
pub fn configure(config: &mut UplinkConfig) {
    if !config.enabled || config.camera == CameraMode::Off {
        config.camera_devices.clear();
        return;
    }
    if let Some(value) =
        std::env::var_os("IVNC_CAMERA_DEVICES").or_else(|| std::env::var_os("IVNC_CAMERA_DEVICE"))
    {
        config.camera_devices = value
            .to_string_lossy()
            .split(',')
            .map(|s| s.trim().to_owned())
            .collect();
    } else if config.camera_devices.is_empty() {
        if let Ok(entries) = fs::read_dir("/sys/class/video4linux") {
            for entry in entries.flatten() {
                if fs::read_to_string(entry.path().join("name"))
                    .is_ok_and(|s| s.trim() == "iVnc Camera")
                {
                    config
                        .camera_devices
                        .push(format!("/dev/{}", entry.file_name().to_string_lossy()));
                }
            }
            config.camera_devices.sort();
        }
    }
    let mut seen = std::collections::HashSet::new();
    config
        .camera_devices
        .retain(|p| seen.insert(p.clone()) && loopback(p, false));
    if !config.camera_devices.is_empty() && config.camera == CameraMode::Isolated {
        if !private_mounts()
            || !config.camera_devices.iter().all(|p| {
                let path = CString::new(p.as_str()).unwrap();
                unsafe {
                    libc::mount(
                        c"/dev/null".as_ptr(),
                        path.as_ptr(),
                        std::ptr::null(),
                        libc::MS_BIND,
                        std::ptr::null(),
                    ) == 0
                }
            })
        {
            log::warn!("Camera isolation unavailable, disabling camera injection");
            config.camera_devices.clear();
        }
    }
}

/// Coordinate supervisors and trusted desktop writers across processes without
/// keeping a video fd open (which interferes with exclusive_caps).
fn lock(path: &str) -> Option<File> {
    let guard = File::open(format!("/sys/class/video4linux/{}/dev", node(path)?)).ok()?;
    (unsafe { libc::flock(guard.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0).then_some(guard)
}

pub fn reserve(config: &mut UplinkConfig) -> Option<File> {
    if config.camera != CameraMode::Isolated {
        return None;
    }
    let reserved = config
        .camera_devices
        .drain(..)
        .find_map(|p| lock(&p).map(|guard| (p, guard)));
    let (device, guard) = reserved?;
    config.camera_devices.push(device);
    Some(guard)
}

pub fn uncover(config: &mut UplinkConfig) {
    if config.camera != CameraMode::Isolated {
        return;
    }
    config.camera_devices.retain(|p| {
        let Ok(path) = CString::new(p.as_str()) else {
            return false;
        };
        node(p).is_some()
            && private_mounts()
            && unsafe { libc::umount2(path.as_ptr(), libc::MNT_DETACH) == 0 }
            // Check output availability on each request, so a temporarily
            // occupied device can recover during the worker's lifetime.
            && loopback(p, false)
    });
}

pub fn camera_paths(config: &UplinkConfig) -> &[String] {
    match config.camera {
        CameraMode::Off => &[],
        CameraMode::Isolated if !crate::remote::worker::is_worker() => &[],
        _ => &config.camera_devices,
    }
}

pub struct Camera {
    pub path: String,
    _guard: Option<File>,
}

impl Camera {
    pub fn open(config: &UplinkConfig) -> Result<Self, &'static str> {
        let mut reason = "device";
        for p in camera_paths(config) {
            let guard = if config.camera == CameraMode::TrustedShared {
                let Some(guard) = lock(p) else {
                    reason = "busy";
                    continue;
                };
                Some(guard)
            } else {
                None
            };
            if loopback(p, true) {
                return Ok(Camera {
                    path: p.clone(),
                    _guard: guard,
                });
            }
        }
        Err(reason)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn microphone_requires_the_intended_route_and_owned_module_id() {
        let modules = "1\tmodule-null-sink\tsink_name=ivnc_mic\n\
                       2\tmodule-remap-source\tmaster=app.monitor source_name=ivnc_input\n\
                       3\tmodule-null-sink\tsink_name=ivnc_mic_other";
        assert!(Module::Sink.matches(modules, Some(1)));
        assert!(!Module::Sink.matches(modules, Some(3)));
        assert!(!Module::Source.matches(modules, None));
        assert!(
            Module::Source.matches(&modules.replace("app.monitor", "ivnc_mic.monitor"), Some(2))
        );
    }

    #[test]
    fn only_explicit_video_nodes_are_eligible() {
        for bad in [
            "",
            "/dev/video",
            "/dev/video1/../null",
            "/dev/null",
            "video10",
            "/dev/video2x",
        ] {
            assert_eq!(node(bad), None);
        }
        assert_eq!(node("/dev/video10"), Some("video10"));
        let mut config = UplinkConfig::default();
        config.camera_devices.push("/dev/video10".into());
        assert!(camera_paths(&config).is_empty());
        config.camera = CameraMode::TrustedShared;
        assert_eq!(camera_paths(&config).len(), 1);
    }
}
