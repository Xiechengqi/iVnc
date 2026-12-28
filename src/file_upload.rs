//! File upload handling for WebRTC and WebSocket data channels.

use crate::config::Config;
use log::warn;
use serde_json::json;
use std::collections::VecDeque;
use std::fs::{self, File};
use std::io::Write;
use std::os::fd::AsRawFd;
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

struct Upload {
    // Legacy clients don't supply an id and never wait for replies.
    id: Option<u32>,
    file: File,
    parent: File,
    name: std::ffi::CString,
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
            // The directory fd pins the validated parent even if the app renames it.
            if unsafe { libc::unlinkat(u.parent.as_raw_fd(), u.name.as_ptr(), 0) } != 0 {
                warn!(
                    "Cannot remove partial upload: {}",
                    std::io::Error::last_os_error()
                );
            }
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
        let (parent, name, file) = open_upload(root, &relative).map_err(|e| {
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
            file,
            parent,
            name,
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
        } else if let Err(err) = u.file.write_all(bytes) {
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
        let Some(u) = self.active.as_mut() else {
            return;
        };
        if u.written != u.size {
            self.abort("size_mismatch");
        } else if let Err(err) = u.file.flush() {
            warn!("File flush error: {err}");
            self.abort("write_failed");
        } else {
            if let Some(id) = u.id {
                self.replies.push_back(format!(
                    "upload,{}",
                    json!({"id":id, "status":"done", "written":u.written})
                ));
            }
            self.active = None;
        }
    }
}

fn resolve_upload_dir(raw: &str) -> Option<PathBuf> {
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

fn open_upload(
    root: &std::path::Path,
    relative: &std::path::Path,
) -> std::io::Result<(File, std::ffi::CString, File)> {
    use std::{
        ffi::CString,
        os::{
            fd::{AsRawFd, FromRawFd},
            unix::{
                ffi::OsStrExt,
                fs::{MetadataExt, OpenOptionsExt},
            },
        },
    };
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
            let fd = unsafe {
                libc::openat(
                    parent.as_raw_fd(),
                    name.as_ptr(),
                    libc::O_WRONLY
                        | libc::O_CREAT
                        | libc::O_NOFOLLOW
                        | libc::O_CLOEXEC
                        | libc::O_NONBLOCK,
                    0o600,
                )
            };
            if fd < 0 {
                return Err(std::io::Error::last_os_error());
            }
            let file = unsafe { File::from_raw_fd(fd) };
            let meta = file.metadata()?;
            if !meta.is_file() || meta.nlink() != 1 {
                return Err(std::io::ErrorKind::PermissionDenied.into());
            }
            file.set_len(0)?;
            return Ok((parent, name, file));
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
        h.control(r#"{"id":1,"action":"end"}"#);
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
        assert_eq!(fs::read(root.join("dir/ok")).unwrap(), b"abcd");
        assert_eq!(fs::metadata(root.join("empty")).unwrap().len(), 0);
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
    fn removes_partial_on_size_write_abort_stall_and_disconnect() {
        let (root, mut h) = fixture();
        let path = root.join("a");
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
                    h.active.as_mut().unwrap().file = File::open(&path).unwrap();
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
                    assert!(!path.exists() && h.next_reply(Instant::now()).is_none());
                    continue;
                }
                _ => {
                    drop(h);
                    assert!(!path.exists());
                    break;
                }
            };
            assert!(!path.exists());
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
        h.control(r#"{"action":"start","id":1,"name":"a","size":1}"#);
        h.handle_binary(b"\x02\0\0\0\x01a");
        h.control(r#"{"action":"start","id":2,"name":"b","size":1}"#);
        assert!(!root.join("a").exists());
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
        h.control(r#"{"id":2,"action":"end"}"#);
        assert_eq!(reply(&mut h, now)["status"], "done");
        assert_eq!(fs::read(root.join("b")).unwrap(), b"b");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn legacy_upload_works_without_any_replies() {
        let (root, mut h) = fixture();
        h.legacy_control("FILE_UPLOAD_START:old:3");
        h.handle_binary(b"\x01a");
        h.legacy_control("FILE_UPLOAD_ERROR:old");
        assert!(!root.join("old").exists());
        h.legacy_control("FILE_UPLOAD_START:dir/file:1:3");
        h.handle_binary(b"\x01abc");
        h.legacy_control("FILE_UPLOAD_END:dir/file:1");
        assert_eq!(fs::read(root.join("dir/file:1")).unwrap(), b"abc");
        assert!(h.next_reply(Instant::now()).is_none());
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
        let (_dir, _name, mut file) =
            open_upload(&root.join("downloads"), std::path::Path::new("nested/ok")).unwrap();
        fs::rename(root.join("downloads/nested"), root.join("saved")).unwrap();
        std::os::unix::fs::symlink(&root, root.join("downloads/nested")).unwrap();
        file.write_all(b"hello").unwrap();
        assert_eq!(fs::read(root.join("saved/ok")).unwrap(), b"hello");
        assert_eq!(fs::read(root.join("secret")).unwrap(), b"secret");
        fs::remove_dir_all(root).unwrap();
    }
}

impl Drop for FileUploadHandler {
    fn drop(&mut self) {
        self.disconnect();
    }
}
