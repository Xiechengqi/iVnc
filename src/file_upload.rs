//! File upload handling for WebRTC and WebSocket data channels.

use crate::config::Config;
use log::warn;
use serde_json::json;
use std::collections::VecDeque;
use std::ffi::{CStr, CString};
use std::fs::{self, File};
use std::io::{self, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Component, PathBuf};
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub struct FileUploadSettings {
    pub upload_dir: Option<PathBuf>,
    pub allow_upload: bool,
}

impl FileUploadSettings {
    pub fn from_config(config: &Config) -> Self {
        let allow_upload = config
            .input
            .file_transfers
            .iter()
            .any(|entry| entry.trim().eq_ignore_ascii_case("upload"));
        let upload_dir = if allow_upload {
            resolve_upload_dir(&config.input.upload_dir)
        } else {
            None
        };

        Self {
            upload_dir,
            allow_upload,
        }
    }
}

const MAX_UPLOAD_BYTES: u64 = 512 * 1024 * 1024;
const ACK_INTERVAL: Duration = Duration::from_millis(5);

// An upload can create the entire destination directory and publish before
// inotify has a watch on it. Remember those versions for the first scan.
static RECENT_UPLOADS: std::sync::Mutex<VecDeque<(u64, u64, i64, i64)>> =
    std::sync::Mutex::new(VecDeque::new());

fn version(meta: &fs::Metadata) -> (u64, u64, i64, i64) {
    (meta.dev(), meta.ino(), meta.mtime(), meta.mtime_nsec())
}

pub(crate) fn recently_uploaded(meta: &fs::Metadata) -> bool {
    RECENT_UPLOADS.lock().unwrap().contains(&version(meta))
}

struct Upload {
    // Legacy clients don't supply an id and never wait for replies.
    id: Option<u32>,
    output: StagedFile,
    size: u64,
    written: u64,
    reported: u64,
    next_ack: Instant,
    last_write: Instant,
}

pub struct FileUploadHandler {
    settings: FileUploadSettings,
    active: Option<Upload>,
    replies: VecDeque<String>,
}

impl FileUploadHandler {
    pub fn new(settings: FileUploadSettings) -> Self {
        Self {
            settings,
            active: None,
            replies: VecDeque::new(),
        }
    }

    pub fn disconnect(&mut self) {
        self.abort("aborted");
        self.replies.clear();
    }

    pub fn expire(&mut self, now: Instant) {
        if self.active.as_ref().is_some_and(|u| {
            u.id.is_some() && now.duration_since(u.last_write) >= Duration::from_secs(30)
        }) {
            self.abort("stalled");
        }
    }

    pub fn replies_full(&self) -> bool {
        self.replies.len() >= 32
    }

    // Keep just the latest cumulative count. Wake even if the sender has
    // filled its entire window and no further chunks arrive.
    pub fn progress_at(&self) -> Option<Instant> {
        let u = self.active.as_ref()?;
        (u.id.is_some() && u.written > u.reported).then_some(u.next_ack)
    }

    pub fn next_reply(&mut self, now: Instant) -> Option<String> {
        if let Some(reply) = self.replies.pop_front() {
            return Some(reply);
        }
        if self.progress_at()? > now {
            return None;
        }
        let u = self.active.as_mut()?;
        u.reported = u.written;
        u.next_ack = now + ACK_INTERVAL;
        Some(format!(
            "upload,{}",
            json!({"id":u.id, "status":"progress", "written":u.written})
        ))
    }

    fn failed(&mut self, id: Option<u32>, reason: &str) {
        if let Some(id) = id {
            self.replies.push_back(format!(
                "upload,{}",
                json!({"id":id, "status":"failed", "reason":reason})
            ));
        } else {
            warn!("Legacy file upload failed: {reason}");
        }
    }

    fn abort(&mut self, reason: &str) {
        if let Some(u) = self.active.take() {
            self.failed(u.id, reason);
        }
    }

    pub fn control(&mut self, payload: &str) {
        let msg: serde_json::Value = serde_json::from_str(payload).unwrap_or_default();
        let Some(id) = msg["id"]
            .as_u64()
            .and_then(|v| u32::try_from(v).ok())
            .filter(|id| *id != 0)
        else {
            self.failed(Some(0), "invalid_request");
            return;
        };
        match msg["action"].as_str() {
            Some("start") => self.start(
                Some(id),
                msg["name"].as_str().unwrap_or_default(),
                msg["size"].as_u64(),
            ),
            Some("end" | "abort") if self.active.as_ref().and_then(|u| u.id) != Some(id) => {}
            Some("end") => self.finish(),
            Some("abort") => self.abort("aborted"),
            _ if self.active.as_ref().and_then(|u| u.id) == Some(id) => {
                self.abort("invalid_request")
            }
            _ => self.failed(Some(id), "invalid_request"),
        }
    }

    pub fn legacy_control(&mut self, message: &str) {
        if let Some(payload) = message.strip_prefix("FILE_UPLOAD_START:") {
            let (name, size) = payload.rsplit_once(':').unwrap_or_default();
            self.start(None, name, size.trim().parse().ok());
        } else if self.active.as_ref().is_some_and(|u| u.id.is_none()) {
            if message.starts_with("FILE_UPLOAD_END:") {
                self.finish();
            } else if message.starts_with("FILE_UPLOAD_ERROR:") {
                self.abort("aborted");
            }
        }
    }

    fn start(&mut self, id: Option<u32>, name: &str, size: Option<u64>) {
        self.abort("replaced");
        match self.open(id, name, size) {
            Ok(upload) => {
                self.active = Some(upload);
                if let Some(id) = id {
                    self.replies
                        .push_back(format!("upload,{}", json!({"id":id, "status":"accepted"})));
                }
            }
            Err(reason) => self.failed(id, reason),
        }
    }

    fn open(&self, id: Option<u32>, name: &str, size: Option<u64>) -> Result<Upload, &'static str> {
        if !self.settings.allow_upload {
            return Err("disabled");
        }
        let size = size.ok_or("invalid_request")?;
        if size > MAX_UPLOAD_BYTES {
            return Err("too_large");
        }
        let root = self.settings.upload_dir.as_ref().ok_or("create_failed")?;
        let relative = sanitize_relative_path(name).ok_or("invalid_name")?;
        let output = open_upload(root, &relative).map_err(|e| {
            warn!("Cannot create upload: {e}");
            if e.raw_os_error() == Some(libc::ENAMETOOLONG) {
                "invalid_name"
            } else {
                "create_failed"
            }
        })?;
        let now = Instant::now();
        Ok(Upload {
            id,
            output,
            size,
            written: 0,
            reported: 0,
            next_ack: now,
            last_write: now,
        })
    }

    pub fn handle_binary(&mut self, data: &[u8]) {
        let Some(u) = self.active.as_mut() else {
            return;
        };
        let bytes = match (u.id, data) {
            (None, [1, bytes @ ..]) => bytes,
            (Some(id), [2, a, b, c, d, bytes @ ..])
                if u32::from_be_bytes([*a, *b, *c, *d]) == id =>
            {
                bytes
            }
            _ => return,
        };
        if bytes.is_empty() {
            return;
        }
        if bytes.len() as u64 > u.size - u.written {
            self.abort("size_mismatch");
        } else if let Err(err) = u.output.file.write_all(bytes) {
            warn!("File write error: {err}");
            self.abort("write_failed");
        } else {
            u.written += bytes.len() as u64;
            u.last_write = Instant::now();
            if u.written == u.size {
                u.next_ack = u.last_write;
            }
        }
    }

    fn finish(&mut self) {
        let Some(u) = self.active.take() else {
            return;
        };
        if u.written != u.size {
            self.failed(u.id, "size_mismatch");
        } else if let Err(err) = u.output.publish(u.size) {
            warn!("Cannot finish file upload: {err}");
            self.failed(u.id, "write_failed");
        } else if let Some(id) = u.id {
            self.replies.push_back(format!(
                "upload,{}",
                json!({"id":id, "status":"done", "written":u.written})
            ));
        }
    }
}

pub(crate) fn resolve_upload_dir(raw: &str) -> Option<PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed == "/sys" || trimmed == "/proc" || trimmed == "/dev" {
        warn!("Refusing to use upload directory {}", trimmed);
        return None;
    }
    let expanded = if trimmed == "~/Desktop" || trimmed.starts_with("~/") {
        if let Ok(home) = std::env::var("HOME") {
            let suffix = trimmed.trim_start_matches("~/");
            PathBuf::from(home).join(suffix)
        } else {
            PathBuf::from(trimmed)
        }
    } else {
        PathBuf::from(trimmed)
    };

    // Defer create_dir_all until an actual upload starts.
    Some(expanded)
}

fn sanitize_relative_path(rel_path: &str) -> Option<PathBuf> {
    let trimmed = rel_path.trim().trim_start_matches(&['/', '\\'][..]);
    if trimmed.is_empty() || trimmed.contains('\0') {
        return None;
    }

    let normalized = trimmed.replace('\\', "/");
    let mut safe = PathBuf::new();
    for component in PathBuf::from(normalized).components() {
        match component {
            Component::Normal(part) => safe.push(part),
            Component::CurDir => {}
            _ => return None,
        }
    }

    if safe.as_os_str().is_empty() {
        None
    } else {
        Some(safe)
    }
}

// Keep all operations relative to the validated parent, even if it is renamed.
struct StagedFile {
    parent: File,
    target: CString,
    temporary: CString,
    file: File,
    published: bool,
}

fn stat_at(parent: &File, name: &CStr) -> io::Result<libc::stat> {
    let mut stat = std::mem::MaybeUninit::uninit();
    let result = unsafe {
        libc::fstatat(
            parent.as_raw_fd(),
            name.as_ptr(),
            stat.as_mut_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        )
    };
    if result != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: fstatat initialized the result on success.
    Ok(unsafe { stat.assume_init() })
}

fn check_target(parent: &File, name: &CStr) -> io::Result<Option<libc::mode_t>> {
    let stat = match stat_at(parent, name) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        result => result?,
    };
    if stat.st_mode & libc::S_IFMT != libc::S_IFREG || stat.st_nlink != 1 {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    // A writable directory alone would let renameat replace a read-only file.
    let flags = libc::AT_EACCESS | libc::AT_SYMLINK_NOFOLLOW;
    if unsafe { libc::faccessat(parent.as_raw_fd(), name.as_ptr(), libc::W_OK, flags) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(Some(stat.st_mode & 0o777))
}

impl StagedFile {
    fn check_temporary(&self) -> io::Result<fs::Metadata> {
        // Another process may have replaced the temporary directory entry.
        let entry = stat_at(&self.parent, &self.temporary)?;
        let file = self.file.metadata()?;
        if entry.st_dev != file.dev() || entry.st_ino != file.ino() {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(file)
    }

    fn publish(mut self, size: u64) -> io::Result<()> {
        self.file.flush()?;
        let file = self.check_temporary()?;
        if file.nlink() != 1 || file.len() != size {
            return Err(io::ErrorKind::InvalidData.into());
        }
        if let Some(mode) = check_target(&self.parent, &self.target)? {
            if unsafe { libc::fchmod(self.file.as_raw_fd(), mode) } != 0 {
                return Err(io::Error::last_os_error());
            }
        }
        let dir = self.parent.as_raw_fd();
        {
            let mut recent = RECENT_UPLOADS.lock().unwrap();
            if recent.len() == 256 {
                recent.pop_front();
            }
            recent.push_back(version(&file));
        }
        if unsafe { libc::renameat(dir, self.temporary.as_ptr(), dir, self.target.as_ptr()) } != 0 {
            return Err(io::Error::last_os_error());
        }
        self.published = true;
        Ok(())
    }
}

impl Drop for StagedFile {
    fn drop(&mut self) {
        if self.published || self.check_temporary().is_err() {
            return;
        }
        if unsafe { libc::unlinkat(self.parent.as_raw_fd(), self.temporary.as_ptr(), 0) } != 0 {
            warn!(
                "Cannot remove partial upload: {}",
                io::Error::last_os_error()
            );
        }
    }
}

fn open_upload(root: &std::path::Path, relative: &std::path::Path) -> io::Result<StagedFile> {
    use std::os::unix::ffi::OsStrExt;
    fs::create_dir_all(root)?;
    let mut parent = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(root)?;
    let parts: Vec<_> = relative.components().collect();
    for (index, part) in parts.iter().enumerate() {
        let Component::Normal(part) = part else {
            return Err(std::io::ErrorKind::InvalidInput.into());
        };
        let name = CString::new(part.as_bytes()).map_err(|_| std::io::ErrorKind::InvalidInput)?;
        if index + 1 == parts.len() {
            check_target(&parent, &name)?;
            // Independent of the target length, including a full NAME_MAX basename.
            let temporary =
                CString::new(format!(".ivnc-upload-{}.part", uuid::Uuid::new_v4())).unwrap();
            let fd = unsafe {
                libc::openat(
                    parent.as_raw_fd(),
                    temporary.as_ptr(),
                    libc::O_WRONLY
                        | libc::O_CREAT
                        | libc::O_EXCL
                        | libc::O_NOFOLLOW
                        | libc::O_CLOEXEC,
                    0o600,
                )
            };
            if fd < 0 {
                return Err(std::io::Error::last_os_error());
            }
            return Ok(StagedFile {
                parent,
                target: name,
                temporary,
                file: unsafe { File::from_raw_fd(fd) },
                published: false,
            });
        }
        if unsafe { libc::mkdirat(parent.as_raw_fd(), name.as_ptr(), 0o700) } != 0
            && std::io::Error::last_os_error().kind() != std::io::ErrorKind::AlreadyExists
        {
            return Err(std::io::Error::last_os_error());
        }
        let fd = unsafe {
            libc::openat(
                parent.as_raw_fd(),
                name.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        };
        if fd < 0 {
            return Err(std::io::Error::last_os_error());
        }
        parent = unsafe { File::from_raw_fd(fd) };
    }
    Err(std::io::ErrorKind::InvalidInput.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn fixture() -> (PathBuf, FileUploadHandler) {
        let root = std::env::temp_dir().join(format!("ivnc-upload-{}", uuid::Uuid::new_v4()));
        let handler = FileUploadHandler::new(FileUploadSettings {
            upload_dir: Some(root.clone()),
            allow_upload: true,
        });
        (root, handler)
    }

    fn reply(handler: &mut FileUploadHandler, now: Instant) -> serde_json::Value {
        let message = handler.next_reply(now).unwrap();
        serde_json::from_str(message.strip_prefix("upload,").unwrap()).unwrap()
    }

    fn assert_only_file(dir: &std::path::Path, name: &str, contents: &[u8]) {
        assert_eq!(fs::read_dir(dir).unwrap().count(), 1);
        assert_eq!(fs::read(dir.join(name)).unwrap(), contents);
    }

    #[test]
    fn acknowledges_writes_and_finishes_only_on_end() {
        let (root, mut h) = fixture();
        h.control(r#"{"id":1,"action":"start","name":"dir/ok","size":4}"#);
        let now = Instant::now();
        assert_eq!(reply(&mut h, now), json!({"id":1,"status":"accepted"}));
        h.handle_binary(b"\x02\0\0\0\x01a");
        assert_eq!(
            reply(&mut h, now),
            json!({"id":1,"status":"progress","written":1})
        );
        h.handle_binary(b"\x02\0\0\0\x01b");
        h.handle_binary(b"\x02\0\0\0\x01c");
        assert!(h.next_reply(now).is_none());
        assert_eq!(h.progress_at(), Some(now + ACK_INTERVAL));
        assert_eq!(reply(&mut h, now + ACK_INTERVAL)["written"], 3);
        h.handle_binary(b"\x02\0\0\0\x01d");
        assert_eq!(
            reply(&mut h, Instant::now()),
            json!({"id":1,"status":"progress","written":4})
        );
        assert!(h.next_reply(now + Duration::from_secs(1)).is_none());
        assert!(!root.join("dir/ok").exists());
        h.control(r#"{"id":1,"action":"end"}"#);
        assert_only_file(&root.join("dir"), "ok", b"abcd");
        assert_eq!(
            reply(&mut h, now),
            json!({"id":1,"status":"done","written":4})
        );
        h.control(r#"{"id":2,"action":"start","name":"empty","size":0}"#);
        assert_eq!(reply(&mut h, now)["status"], "accepted");
        h.control(r#"{"id":2,"action":"end"}"#);
        assert_eq!(
            reply(&mut h, now),
            json!({"id":2,"status":"done","written":0})
        );
        drop(h);
        let empty = fs::metadata(root.join("empty")).unwrap();
        assert_eq!(empty.len(), 0);
        assert_eq!(empty.permissions().mode() & 0o777, 0o600);
        assert_eq!(fs::read_dir(&root).unwrap().count(), 2);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn reports_rejections_without_creating_a_file() {
        let (root, mut h) = fixture();
        let start = r#"{"action":"start","id":1,"name":"a","size":1}"#;
        h.settings.allow_upload = false;
        h.control(start);
        h.settings.allow_upload = true;
        h.control(r#"{"action":"start","id":1,"name":"a","size":536870913}"#);
        h.control(r#"{"action":"start","id":1,"name":"../bad","size":1}"#);
        h.control(r#"{"action":"start","id":1,"name":"a","size":-1}"#);
        assert!(!root.exists());
        fs::write(&root, b"not a directory").unwrap();
        h.control(start);
        for reason in [
            "disabled",
            "too_large",
            "invalid_name",
            "invalid_request",
            "create_failed",
        ] {
            assert_eq!(
                reply(&mut h, Instant::now()),
                json!({"id":1,"status":"failed","reason":reason})
            );
        }
        assert!(h.active.is_none());
        fs::remove_file(root).unwrap();
    }

    #[test]
    fn failed_replacements_leave_only_the_original_file() {
        let (root, mut h) = fixture();
        fs::create_dir(&root).unwrap();
        let path = root.join("a");
        fs::write(&path, b"original").unwrap();
        for reason in [
            "short",
            "long",
            "write_failed",
            "aborted",
            "stalled",
            "disconnect",
            "drop",
        ] {
            h.control(r#"{"action":"start","id":1,"name":"a","size":2}"#);
            assert_eq!(reply(&mut h, Instant::now())["status"], "accepted");
            h.handle_binary(b"\x02\0\0\0\x01a");
            assert_eq!(fs::read(&path).unwrap(), b"original");
            let tmp = root.join(
                h.active
                    .as_ref()
                    .unwrap()
                    .output
                    .temporary
                    .to_str()
                    .unwrap(),
            );
            assert!(tmp
                .file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with(".ivnc-upload-"));
            assert_eq!(fs::read(&tmp).unwrap(), b"a");
            let code = match reason {
                "short" => {
                    h.control(r#"{"id":1,"action":"end"}"#);
                    "size_mismatch"
                }
                "long" => {
                    h.handle_binary(b"\x02\0\0\0\x01bc");
                    "size_mismatch"
                }
                "write_failed" => {
                    h.active.as_mut().unwrap().output.file = File::open(&tmp).unwrap();
                    h.handle_binary(b"\x02\0\0\0\x01b");
                    reason
                }
                "aborted" => {
                    h.control(r#"{"id":1,"action":"abort"}"#);
                    reason
                }
                "stalled" => {
                    h.expire(Instant::now() + Duration::from_secs(31));
                    reason
                }
                "disconnect" => {
                    h.disconnect();
                    assert_only_file(&root, "a", b"original");
                    assert!(h.next_reply(Instant::now()).is_none());
                    continue;
                }
                _ => {
                    drop(h);
                    assert_only_file(&root, "a", b"original");
                    break;
                }
            };
            assert_only_file(&root, "a", b"original");
            assert_eq!(
                reply(&mut h, Instant::now()),
                json!({"id":1,"status":"failed","reason":code})
            );
            assert!(h.next_reply(Instant::now()).is_none());
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn replacement_discards_even_a_fully_written_file_and_ignores_stale_data() {
        let (root, mut h) = fixture();
        fs::create_dir(&root).unwrap();
        let target = root.join("a");
        fs::write(&target, b"old").unwrap();
        let mut permissions = fs::metadata(&target).unwrap().permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&target, permissions).unwrap();
        h.control(r#"{"action":"start","id":1,"name":"a","size":1}"#);
        h.handle_binary(b"\x02\0\0\0\x01a");
        h.control(r#"{"action":"start","id":2,"name":"a","size":1}"#);
        assert_eq!(fs::read_dir(&root).unwrap().count(), 2);
        let now = Instant::now();
        assert_eq!(reply(&mut h, now)["status"], "accepted");
        assert_eq!(
            reply(&mut h, now),
            json!({"id":1,"status":"failed","reason":"replaced"})
        );
        assert_eq!(reply(&mut h, now)["id"], 2);
        h.handle_binary(b"\x02\0\0\0\x01a");
        h.handle_binary(b"\x01a");
        h.legacy_control("FILE_UPLOAD_END:a");
        h.control(r#"{"id":1,"action":"abort"}"#);
        h.handle_binary(b"\x02\0\0\0\x02b");
        assert_eq!(fs::read(root.join("a")).unwrap(), b"old");
        h.control(r#"{"id":2,"action":"end"}"#);
        assert_only_file(&root, "a", b"b");
        assert_eq!(
            fs::metadata(&target).unwrap().permissions().mode() & 0o777,
            0o755
        );
        assert_eq!(reply(&mut h, now)["status"], "done");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn legacy_upload_works_without_any_replies() {
        let (root, mut h) = fixture();
        let dir = root.join("dir");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("file:1"), b"old").unwrap();
        h.legacy_control("FILE_UPLOAD_START:dir/file:1:3");
        h.handle_binary(b"\x01a");
        h.legacy_control("FILE_UPLOAD_ERROR:dir/file:1");
        assert_only_file(&dir, "file:1", b"old");
        h.legacy_control("FILE_UPLOAD_START:dir/file:1:3");
        h.handle_binary(b"\x01abc");
        assert_eq!(fs::read(dir.join("file:1")).unwrap(), b"old");
        h.legacy_control("FILE_UPLOAD_END:dir/file:1");
        assert_only_file(&dir, "file:1", b"abc");
        assert!(h.next_reply(Instant::now()).is_none());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn rejects_unsafe_targets_at_start_and_again_before_rename() {
        for kind in ["symlink", "hardlink", "directory", "fifo"] {
            let (root, mut h) = fixture();
            let start = r#"{"action":"start","id":1,"name":"target","size":1}"#;
            h.control(start);
            assert_eq!(reply(&mut h, Instant::now())["status"], "accepted");
            h.handle_binary(b"\x02\0\0\0\x01x");
            let target = root.join("target");
            let other = root.join("other");
            fs::write(&other, b"original").unwrap();
            match kind {
                "symlink" => std::os::unix::fs::symlink(&other, &target).unwrap(),
                "hardlink" => fs::hard_link(&other, &target).unwrap(),
                "directory" => fs::create_dir(&target).unwrap(),
                _ => {
                    let path = CString::new(target.as_os_str().as_encoded_bytes()).unwrap();
                    assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);
                }
            }
            let inode = fs::symlink_metadata(&target).unwrap().ino();
            h.control(r#"{"id":1,"action":"end"}"#);
            assert_eq!(
                reply(&mut h, Instant::now())["reason"],
                "write_failed",
                "{kind}"
            );
            assert_eq!(fs::read_dir(&root).unwrap().count(), 2);
            h.control(start);
            assert_eq!(
                reply(&mut h, Instant::now())["reason"],
                "create_failed",
                "{kind}"
            );
            assert_eq!(fs::symlink_metadata(&target).unwrap().ino(), inode);
            assert_eq!(fs::read(&other).unwrap(), b"original");
            assert_eq!(fs::read_dir(&root).unwrap().count(), 2);
            fs::remove_dir_all(root).unwrap();
        }
    }

    #[test]
    fn temporary_name_does_not_reduce_the_filename_limit() {
        let (root, mut h) = fixture();
        let name = "界".repeat(85);
        assert_eq!(name.len(), 255);
        h.control(&json!({"action":"start","id":1,"name":name,"size":0}).to_string());
        assert_eq!(reply(&mut h, Instant::now())["status"], "accepted");
        h.control(r#"{"id":1,"action":"end"}"#);
        assert_eq!(reply(&mut h, Instant::now())["status"], "done");
        h.control(&json!({"action":"start","id":2,"name":format!("{name}x"),"size":0}).to_string());
        assert_eq!(reply(&mut h, Instant::now())["reason"], "invalid_name");
        assert_only_file(&root, &name, b"");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn never_publishes_or_unlinks_a_replacement_for_the_temporary_file() {
        let (root, mut h) = fixture();
        h.control(r#"{"action":"start","id":1,"name":"a","size":1}"#);
        assert_eq!(reply(&mut h, Instant::now())["status"], "accepted");
        h.handle_binary(b"\x02\0\0\0\x01x");
        let tmp = root.join(
            h.active
                .as_ref()
                .unwrap()
                .output
                .temporary
                .to_str()
                .unwrap(),
        );
        fs::remove_file(&tmp).unwrap();
        fs::write(&tmp, b"unrelated").unwrap();
        h.control(r#"{"id":1,"action":"end"}"#);
        assert_eq!(reply(&mut h, Instant::now())["reason"], "write_failed");
        assert!(!root.join("a").exists());
        assert_eq!(fs::read(tmp).unwrap(), b"unrelated");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn upload_rejects_symlinks_and_hardlinks_and_keeps_renamed_parent() {
        let root = std::env::temp_dir().join(format!("ivnc-upload-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(root.join("downloads")).unwrap();
        fs::write(root.join("secret"), b"secret").unwrap();
        std::os::unix::fs::symlink(&root, root.join("downloads/out")).unwrap();
        fs::hard_link(root.join("secret"), root.join("downloads/link")).unwrap();
        for name in ["out/secret", "link", "../secret"] {
            assert!(open_upload(&root.join("downloads"), std::path::Path::new(name)).is_err());
        }
        let mut staged =
            open_upload(&root.join("downloads"), std::path::Path::new("nested/ok")).unwrap();
        fs::rename(root.join("downloads/nested"), root.join("saved")).unwrap();
        std::os::unix::fs::symlink(&root, root.join("downloads/nested")).unwrap();
        staged.file.write_all(b"hello").unwrap();
        staged.publish(5).unwrap();
        assert_only_file(&root.join("saved"), "ok", b"hello");
        assert!(!root.join("ok").exists());
        assert_eq!(fs::read(root.join("secret")).unwrap(), b"secret");
        fs::remove_dir_all(root).unwrap();
    }
}
