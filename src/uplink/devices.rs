//! Device ownership stays at the source instance. Never load kernel modules or
//! select an unrelated camera in response to browser traffic.

use crate::config::{CameraMode, UplinkConfig};
use std::ffi::{CStr, CString};
use std::fs::{self, File, OpenOptions};
use std::os::fd::{AsRawFd, FromRawFd, RawFd};
use std::os::unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt};
use std::process::Command;
use std::sync::{LazyLock, Mutex, MutexGuard, OnceLock};
use std::time::Duration;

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

// Only a self-restart should leave the manager's masked namespace. A fresh
// manager must discover real loopbacks, not the old /dev/null overlays.
static ORIGINAL_MOUNTS: OnceLock<File> = OnceLock::new();

pub fn prepare_self_restart(command: &mut Command) {
    use std::os::unix::process::CommandExt;
    if let Some(namespace) = ORIGINAL_MOUNTS.get() {
        let fd = namespace.as_raw_fd();
        // The descriptor is pinned for the process lifetime and CLOEXEC.
        unsafe {
            command.pre_exec(move || {
                if libc::setns(fd, libc::CLONE_NEWNS) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }
}

/// The manager, desktop helpers and *all* supervisors inherit the masked
/// namespace. Each worker may expose a leased device in a private copy.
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
        let Some(namespace) = File::open("/proc/self/ns/mnt")
            .ok()
            .filter(|_| private_mounts())
        else {
            log::warn!("Camera isolation unavailable, disabling camera injection");
            config.camera_devices.clear();
            return;
        };
        let _ = ORIGINAL_MOUNTS.set(namespace);
        if !config.camera_devices.iter().all(|p| {
            let path = CString::new(p.as_str()).unwrap();
            bind(c"/dev/null", &path)
        }) {
            log::warn!("Cannot mask camera pool, disabling camera injection");
            config.camera_devices.clear();
        }
    }
}

/// The sysfs device attribute is shared by the supervisor and worker. Opening
/// it doesn't hold the video device open, even with exclusive_caps enabled.
fn lock_path(path: &str) -> Option<String> {
    Some(format!("/sys/class/video4linux/{}/dev", node(path)?))
}

fn try_lock(file: &File) -> bool {
    unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) == 0 }
}

pub fn supervise_cameras(config: &mut UplinkConfig) -> Vec<File> {
    let mut files = Vec::new();
    if config.camera == CameraMode::Isolated {
        config.camera_devices.retain(|p| {
            if let Some(file) = lock_path(p).and_then(|path| File::open(path).ok()) {
                files.push(file);
                true
            } else {
                false
            }
        });
    }
    files
}

fn bind(source: &CStr, target: &CStr) -> bool {
    unsafe {
        libc::mount(
            source.as_ptr(),
            target.as_ptr(),
            std::ptr::null(),
            libc::MS_BIND,
            std::ptr::null(),
        ) == 0
    }
}

fn unmount(path: &CStr) -> std::io::Result<()> {
    // Never use MNT_DETACH for a lease: it would let old readers keep
    // receiving frames after the device was assigned to another application.
    if unsafe { libc::umount2(path.as_ptr(), libc::UMOUNT_NOFOLLOW) } == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

struct Node {
    path: CString,
    // O_PATH pins the original inode behind the mask, without opening the
    // driver or keeping a reference to any later per-capture bind mount.
    source: File,
    lock: File,
}

impl Node {
    fn expose(&self) -> bool {
        // Hot removal can recycle a video number. The supervisor's lock
        // must still identify this generation of the sysfs node.
        if !same_lock(self.path.to_str().unwrap(), self.lock.as_raw_fd()) {
            return false;
        }
        let source = CString::new(format!("/proc/self/fd/{}", self.source.as_raw_fd())).unwrap();
        bind(&source, &self.path)
    }

    fn unlock(&self) {
        // The supervisor also holds this description, so close alone would
        // keep the lock until application exit.
        if unsafe { libc::flock(self.lock.as_raw_fd(), libc::LOCK_UN) } != 0 {
            log::error!("Cannot unlock camera, retaining reservation until exit");
        }
    }
}

#[derive(Default)]
struct Pool {
    nodes: Vec<Node>,
    mounted: Option<usize>,
    writing: bool,
    polling: bool,
}

static CAMERAS: LazyLock<Mutex<Pool>> = LazyLock::new(Mutex::default);

fn cameras() -> MutexGuard<'static, Pool> {
    CAMERAS.lock().unwrap_or_else(|err| err.into_inner())
}

fn same_lock(path: &str, fd: RawFd) -> bool {
    lock_path(path)
        .and_then(|p| fs::metadata(p).ok())
        .is_some_and(|expected| {
            fs::metadata(format!("/proc/self/fd/{fd}"))
                .is_ok_and(|got| got.dev() == expected.dev() && got.ino() == expected.ino())
        })
}

/// Before spawning application processes, put each worker in a private
/// namespace with the same masks as the manager. Never inherit lock or
/// device descriptors into an application.
pub fn prepare_cameras(config: &mut UplinkConfig, fds: Vec<RawFd>) -> Result<(), String> {
    if config.camera != CameraMode::Isolated || config.camera_devices.is_empty() {
        return Ok(());
    }
    if config.camera_devices.len() != fds.len() {
        return Err("Invalid camera descriptor count".into());
    }
    let mut locks = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for (path, fd) in config.camera_devices.iter().zip(fds) {
        // The one-shot supervisor pipe carries one owned, distinct fd per
        // eligible path. Validate the inherited descriptions before adoption.
        if fd <= 2
            || !seen.insert(fd)
            || unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) } != 0
        {
            return Err("Invalid camera lock descriptor".into());
        }
        locks.push(same_lock(path, fd).then(|| unsafe { File::from_raw_fd(fd) }));
    }
    if !private_mounts() {
        log::warn!("Camera isolation unavailable in application worker");
        config.camera_devices.clear();
        return Ok(());
    }
    let mut pool = cameras();
    let paths = std::mem::take(&mut config.camera_devices);
    for (path, lock) in paths.into_iter().zip(locks) {
        let Some(lock) = lock else { continue };
        let target = CString::new(path.as_str()).unwrap();
        if unmount(&target).is_err() {
            continue;
        }
        let source = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_PATH | libc::O_NOFOLLOW)
            .open(&path);
        if !bind(c"/dev/null", &target) {
            // No unmasked application may outlive a failure to reinstate
            // the manager's mask. This runs before launching any children.
            return Err("Cannot restore isolated camera mask".into());
        }
        if let Ok(source) = source {
            pool.nodes.push(Node {
                path: target,
                source,
                lock,
            });
            config.camera_devices.push(path);
        }
    }
    Ok(())
}

impl Pool {
    fn acquire(&mut self) -> Result<String, &'static str> {
        if self.writing {
            return Err("busy");
        }
        // A previous reader may still be holding the black frame. Only this
        // same application may resume its device until that reader goes away.
        if let Some(index) = self.mounted {
            return self.start(index);
        }
        let mut reason = "device";
        for index in 0..self.nodes.len() {
            let node = &self.nodes[index];
            if !try_lock(&node.lock) {
                reason = "busy";
                continue;
            }
            if !node.expose() {
                node.unlock();
                continue;
            }
            self.mounted = Some(index);
            if let Ok(path) = self.start(index) {
                return Ok(path);
            }
            self.release();
            if self.mounted.is_some() {
                return Err("busy");
            }
        }
        Err(reason)
    }

    fn start(&mut self, index: usize) -> Result<String, &'static str> {
        let node = &self.nodes[index];
        let path = node.path.to_str().unwrap();
        if !same_lock(path, node.lock.as_raw_fd()) || !loopback(path, true) {
            return Err("device");
        }
        self.writing = true;
        Ok(path.to_owned())
    }

    fn hide(&mut self) -> bool {
        let Some(index) = self.mounted else {
            return true;
        };
        let node = &self.nodes[index];
        match unmount(&node.path) {
            Ok(()) => {
                self.mounted = None;
                node.unlock();
                true
            }
            Err(error) if error.raw_os_error() == Some(libc::EBUSY) => false,
            Err(error) => {
                // Retain the lock on any unexpected namespace failure.
                log::warn!("Cannot hide isolated camera, retaining reservation: {error}");
                true
            }
        }
    }

    fn release(&mut self) {
        self.writing = false;
        if self.hide() || self.polling {
            return;
        }
        log::info!("Camera reader still attached, holding node until close");
        // At most one waiter per worker. Stop acknowledgement never depends
        // on an application closing its own getUserMedia stream.
        self.polling = std::thread::Builder::new()
            .name("camera-release".into())
            .spawn(|| loop {
                std::thread::sleep(Duration::from_millis(250));
                let mut pool = cameras();
                if pool.writing || pool.hide() {
                    pool.polling = false;
                    break;
                }
            })
            .is_ok();
        if !self.polling {
            log::warn!("Cannot monitor camera reader, retaining reservation until next use");
        }
    }
}

pub fn camera_paths(config: &UplinkConfig) -> &[String] {
    match config.camera {
        CameraMode::Off => &[],
        CameraMode::Isolated if !crate::remote::worker::is_worker() => &[],
        _ => &config.camera_devices,
    }
}

enum Lease {
    Isolated,
    Shared { _guard: File },
}

pub struct Camera {
    pub path: String,
    lease: Lease,
}

impl Camera {
    pub fn open(config: &UplinkConfig) -> Result<Self, &'static str> {
        let paths = camera_paths(config);
        if paths.is_empty() {
            return Err("device");
        }
        if config.camera == CameraMode::Isolated {
            return cameras().acquire().map(|path| Camera {
                path,
                lease: Lease::Isolated,
            });
        }
        let mut reason = "device";
        for p in paths {
            if let Some(guard) = lock_path(p).and_then(|path| File::open(path).ok()) {
                if !try_lock(&guard) {
                    reason = "busy";
                    continue;
                }
                if loopback(p, true) {
                    return Ok(Camera {
                        path: p.clone(),
                        lease: Lease::Shared { _guard: guard },
                    });
                }
            }
        }
        Err(reason)
    }
}

impl Drop for Camera {
    fn drop(&mut self) {
        if matches!(self.lease, Lease::Isolated) {
            cameras().release();
        }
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
