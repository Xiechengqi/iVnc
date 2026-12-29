//! File upload handling for WebRTC and WebSocket data channels.

use crate::config::Config;
use log::warn;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::ffi::{CStr, CString};
use std::fs::{self, File};
use std::io::{self, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use uuid::Uuid;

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

const LEGACY_LIMIT: u64 = 512 * 1024 * 1024;
const RESERVE: u64 = 1024 * 1024 * 1024;
const RESUME_TTL: Duration = Duration::from_secs(600);
const MAX_PARKED: usize = 16;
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

// Only start, handoff and teardown touch the registry. Data and acknowledgements
// lock just this upload. Moving the state out of a slot permanently disarms its
// previous owner, even if that session is still receiving ordered packets.
#[derive(Default)]
enum State {
    Writing(Upload),
    Done,
    #[default]
    Detached,
}

type Slot = Arc<Mutex<State>>;

enum Resumed {
    Writing(Slot, u64),
    Done,
    Failed(&'static str),
}

struct Record {
    token: Uuid,
    root: PathBuf,
    directory: (u64, u64),
    name: String,
    size: u64,
    slot: Slot,
    expires: Option<Instant>,
    completed: bool,
}

#[derive(Default)]
pub struct UploadRegistry {
    records: Vec<Record>,
    stopped: bool,
}

impl UploadRegistry {
    pub fn reap(&mut self, now: Instant) {
        self.records.retain(|r| r.expires.is_none_or(|at| at > now));
    }

    pub fn shutdown(&mut self) {
        self.stopped = true;
        for record in self.records.drain(..) {
            *record.slot.lock().unwrap() = State::Detached;
        }
    }

    fn park(&mut self, slot: &Slot, now: Instant) {
        let Some(index) = self.records.iter().position(|r| Arc::ptr_eq(&r.slot, slot)) else {
            return;
        };
        let done = match &*slot.lock().unwrap() {
            State::Done => true,
            State::Writing(u) if u.written > 0 => false,
            // Losing the very first accepted reply leaves the client without
            // a token. There is no prefix to save or to retransmit yet.
            _ => {
                self.records.swap_remove(index);
                return;
            }
        };
        self.records[index].expires = Some(now + RESUME_TTL);
        // Successful uploads only retain a receipt. They must not evict a
        // paused transfer when other clients send many tiny files.
        self.records[index].completed = done;
        let parked = self.records.iter().enumerate().filter_map(|(i, r)| {
            let at = r.expires?;
            (r.completed == done).then_some((at, i))
        });
        let limit = if done { 256 } else { MAX_PARKED };
        if parked.clone().count() > limit {
            let (_, i) = parked.min().unwrap();
            self.records.swap_remove(i);
        }
    }

    fn resume(
        &mut self,
        token: Uuid,
        root: &Path,
        name: &str,
        size: u64,
        id: u32,
    ) -> Option<Resumed> {
        let now = Instant::now();
        self.reap(now);
        let i = self
            .records
            .iter()
            .position(|r| r.token == token && r.root == root && r.name == name && r.size == size)?;
        let record = &mut self.records[i];
        let dir = root.symlink_metadata().ok()?;
        if (dir.dev(), dir.ino()) != record.directory {
            return None;
        }
        let mut state = record.slot.lock().unwrap();
        let u = match &mut *state {
            State::Done => return Some(Resumed::Done),
            State::Detached => return None,
            State::Writing(u) => u,
        };
        let intact = u
            .output
            .check_temporary()
            .is_ok_and(|m| m.len() == u.written && m.nlink() == 1);
        let space = check_space(size, u.written, || available(&u.output.parent));
        if !intact || space.is_err() {
            *state = State::Detached;
            drop(state);
            self.records.swap_remove(i);
            return space.err().map(Resumed::Failed);
        }
        u.id = Some(id);
        u.reported = u.written;
        u.last_write = now;
        u.next_ack = now;
        let written = u.written;
        let slot = Arc::new(Mutex::new(std::mem::take(&mut *state)));
        drop(state);
        record.slot = slot.clone();
        record.expires = None;
        Some(Resumed::Writing(slot, written))
    }
}

pub struct FileUploadHandler {
    settings: FileUploadSettings,
    registry: Arc<Mutex<UploadRegistry>>,
    active: Option<Slot>,
    replies: VecDeque<String>,
}

impl Drop for FileUploadHandler {
    fn drop(&mut self) {
        self.disconnect();
    }
}

impl FileUploadHandler {
    pub fn new(settings: FileUploadSettings, registry: Arc<Mutex<UploadRegistry>>) -> Self {
        Self {
            settings,
            registry,
            active: None,
            replies: VecDeque::new(),
        }
    }

    pub fn disconnect(&mut self) {
        if let Some(slot) = self.active.take() {
            self.registry.lock().unwrap().park(&slot, Instant::now());
        }
        self.replies.clear();
    }

    fn active_id(&self) -> Option<u32> {
        match &*self.active.as_ref()?.lock().unwrap() {
            State::Writing(u) => u.id,
            _ => None,
        }
    }

    pub fn expire(&mut self, now: Instant) {
        let Some(slot) = &self.active else { return };
        let id = match &*slot.lock().unwrap() {
            State::Writing(u) if now.duration_since(u.last_write) >= Duration::from_secs(30) => {
                u.id
            }
            _ => None,
        };
        if let Some(id) = id {
            self.registry.lock().unwrap().park(slot, now);
            self.active = None;
            self.failed(Some(id), "stalled");
        }
    }

    pub fn replies_full(&self) -> bool {
        self.replies.len() >= 32
    }

    // Keep just the latest cumulative count. Wake even if the sender has
    // filled its entire window and no further chunks arrive.
    pub fn progress_at(&self) -> Option<Instant> {
        let state = self.active.as_ref()?.lock().unwrap();
        let State::Writing(u) = &*state else {
            return None;
        };
        (u.id.is_some() && u.written > u.reported).then_some(u.next_ack)
    }

    pub fn next_reply(&mut self, now: Instant) -> Option<String> {
        if let Some(reply) = self.replies.pop_front() {
            return Some(reply);
        }
        if self.progress_at()? > now {
            return None;
        }
        let mut state = self.active.as_ref()?.lock().unwrap();
        let State::Writing(u) = &mut *state else {
            return None;
        };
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
        let Some(slot) = self.active.take() else {
            return;
        };
        let previous = std::mem::take(&mut *slot.lock().unwrap());
        if let State::Writing(u) = previous {
            self.forget(&slot);
            self.failed(u.id, reason);
        }
    }

    fn forget(&self, slot: &Slot) {
        self.registry
            .lock()
            .unwrap()
            .records
            .retain(|r| !Arc::ptr_eq(&r.slot, slot));
    }

    pub fn control(&mut self, payload: &str) {
        let msg: Value = serde_json::from_str(payload).unwrap_or_default();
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
                &msg["resume"],
            ),
            Some("end" | "abort") if self.active_id() != Some(id) => {}
            Some("end") => self.finish(),
            Some("abort") => self.abort("aborted"),
            _ if self.active_id() == Some(id) => self.abort("invalid_request"),
            _ => self.failed(Some(id), "invalid_request"),
        }
    }

    pub fn legacy_control(&mut self, message: &str) {
        if let Some(payload) = message.strip_prefix("FILE_UPLOAD_START:") {
            let (name, size) = payload.rsplit_once(':').unwrap_or_default();
            self.start(None, name, size.trim().parse().ok(), &Value::Null);
        } else if self.active.is_some() && self.active_id().is_none() {
            if message.starts_with("FILE_UPLOAD_END:") {
                self.finish();
            } else if message.starts_with("FILE_UPLOAD_ERROR:") {
                self.abort("aborted");
            }
        }
    }

    fn start(&mut self, id: Option<u32>, name: &str, size: Option<u64>, resume: &Value) {
        // Try handoff before replacing the local upload: a brief interruption
        // can recover on the same ordered channel.
        if self.settings.allow_upload {
            if let (Some(id), Some(size), Some(root), Some(token)) = (
                id,
                size,
                self.settings.upload_dir.as_deref(),
                resume.as_str().and_then(|t| Uuid::parse_str(t).ok()),
            ) {
                let found = self
                    .registry
                    .lock()
                    .unwrap()
                    .resume(token, root, name, size, id);
                if let Some(found) = found {
                    self.abort("replaced");
                    match found {
                        Resumed::Done => self.done(id, size),
                        Resumed::Failed(reason) => self.failed(Some(id), reason),
                        Resumed::Writing(slot, written) => {
                            self.active = Some(slot);
                            self.accepted(id, Some(token), written);
                        }
                    }
                    return;
                }
            }
        }
        self.abort("replaced");
        let resumable = resume == true || resume.is_string();
        let upload = match self.open(id, name, size, resumable) {
            Ok(upload) => upload,
            Err(reason) => return self.failed(id, reason),
        };
        let size = upload.size;
        let directory = upload.output.directory;
        let slot = Arc::new(Mutex::new(State::Writing(upload)));
        let token = resumable.then(Uuid::new_v4);
        if let Some(token) = token {
            let mut registry = self.registry.lock().unwrap();
            if registry.stopped {
                drop(registry);
                return self.failed(id, "disabled");
            }
            registry.records.push(Record {
                token,
                root: self.settings.upload_dir.clone().unwrap(),
                directory,
                name: name.into(),
                size,
                slot: slot.clone(),
                expires: None,
                completed: false,
            });
        }
        self.active = Some(slot);
        if let Some(id) = id {
            self.accepted(id, token, 0);
        }
    }

    fn accepted(&mut self, id: u32, token: Option<Uuid>, written: u64) {
        let mut reply = json!({"id":id, "status":"accepted"});
        if let Some(token) = token {
            reply["resume"] = token.to_string().into();
            reply["written"] = written.into();
        }
        self.replies.push_back(format!("upload,{reply}"));
    }

    fn done(&mut self, id: u32, written: u64) {
        self.replies.push_back(format!(
            "upload,{}",
            json!({"id":id, "status":"done", "written":written})
        ));
    }

    fn open(
        &self,
        id: Option<u32>,
        name: &str,
        size: Option<u64>,
        resumable: bool,
    ) -> Result<Upload, &'static str> {
        if !self.settings.allow_upload {
            return Err("disabled");
        }
        let size = size.ok_or("invalid_request")?;
        if !resumable && size > LEGACY_LIMIT {
            return Err("too_large");
        }
        let root = self.settings.upload_dir.as_ref().ok_or("create_failed")?;
        let relative = sanitize_relative_path(name).ok_or("invalid_name")?;
        let output = open_upload(root, &relative).map_err(|e| {
            warn!("Cannot create upload: {e}");
            if e.raw_os_error() == Some(libc::ENAMETOOLONG) {
                "invalid_name"
            } else {
                io_reason(&e, "create_failed")
            }
        })?;
        check_space(size, 0, || available(&output.parent))?;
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
        let Some(slot) = &self.active else { return };
        let mut state = slot.lock().unwrap();
        let State::Writing(u) = &mut *state else {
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
        let reason = if bytes.len() as u64 > u.size - u.written {
            "size_mismatch"
        } else if let Err(err) = u.output.file.write_all(bytes) {
            warn!("File write error: {err}");
            io_reason(&err, "write_failed")
        } else {
            u.written += bytes.len() as u64;
            u.last_write = Instant::now();
            if u.written == u.size {
                u.next_ack = u.last_write;
            }
            return;
        };
        let id = u.id;
        *state = State::Detached;
        drop(state);
        self.forget(slot);
        self.active = None;
        self.failed(id, reason);
    }

    fn finish(&mut self) {
        let Some(slot) = self.active.take() else {
            return;
        };
        let mut state = slot.lock().unwrap();
        let State::Writing(u) = std::mem::take(&mut *state) else {
            return;
        };
        let reason = if u.written != u.size {
            "size_mismatch"
        } else if let Err(err) = u.output.publish(u.size) {
            warn!("Cannot finish file upload: {err}");
            io_reason(&err, "write_failed")
        } else {
            *state = State::Done;
            drop(state);
            self.registry.lock().unwrap().park(&slot, Instant::now());
            if let Some(id) = u.id {
                self.done(id, u.written);
            }
            return;
        };
        drop(state);
        self.forget(&slot);
        self.failed(u.id, reason);
    }
}

fn io_reason(err: &io::Error, fallback: &'static str) -> &'static str {
    if err.raw_os_error() == Some(libc::ENOSPC) {
        "no_space"
    } else {
        fallback
    }
}

fn check_space(
    size: u64,
    written: u64,
    free: impl FnOnce() -> io::Result<u64>,
) -> Result<(), &'static str> {
    if size > LEGACY_LIMIT {
        let available = free().map_err(|e| io_reason(&e, "create_failed"))?;
        if available.saturating_sub(size - written) < RESERVE {
            return Err("no_space");
        }
    }
    Ok(())
}

fn available(parent: &File) -> io::Result<u64> {
    let mut stat = std::mem::MaybeUninit::uninit();
    if unsafe { libc::fstatvfs(parent.as_raw_fd(), stat.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: fstatvfs initialized the result on success. Use the validated
    // target parent (it may be a mount) and exclude privileged reserves.
    let stat = unsafe { stat.assume_init() };
    Ok(stat.f_bavail.saturating_mul(stat.f_frsize))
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
    directory: (u64, u64),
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
    let dir = parent.metadata()?;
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
                directory: (dir.dev(), dir.ino()),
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
        let handler = FileUploadHandler::new(
            FileUploadSettings {
                upload_dir: Some(root.clone()),
                allow_upload: true,
            },
            Arc::default(),
        );
        (root, handler)
    }

    fn temporary(handler: &FileUploadHandler) -> String {
        let state = handler.active.as_ref().unwrap().lock().unwrap();
        let State::Writing(u) = &*state else { panic!() };
        u.output.temporary.to_str().unwrap().to_string()
    }

    fn set_writer(handler: &FileUploadHandler, file: File) {
        let mut state = handler.active.as_ref().unwrap().lock().unwrap();
        let State::Writing(u) = &mut *state else {
            panic!()
        };
        u.output.file = file;
    }

    fn reply(handler: &mut FileUploadHandler, now: Instant) -> Value {
        let message = handler.next_reply(now).unwrap();
        serde_json::from_str(message.strip_prefix("upload,").unwrap()).unwrap()
    }

    fn assert_only_file(dir: &std::path::Path, name: &str, contents: &[u8]) {
        assert_eq!(fs::read_dir(dir).unwrap().count(), 1);
        assert_eq!(fs::read(dir.join(name)).unwrap(), contents);
    }

    fn peer(h: &FileUploadHandler) -> FileUploadHandler {
        FileUploadHandler::new(h.settings.clone(), h.registry.clone())
    }

    fn start(h: &mut FileUploadHandler, id: u32, name: &str, size: u64, resume: Value) -> Value {
        h.control(
            &json!({"action":"start","id":id,"name":name,"size":size,"resume":resume}).to_string(),
        );
        reply(h, Instant::now())
    }

    #[test]
    fn handoff_keeps_unreported_writes_and_replays_lost_done() {
        let (root, mut old) = fixture();
        let mut next = peer(&old);
        let accepted = start(&mut old, 1, "a", 4, json!(true));
        let token = &accepted["resume"];
        assert_eq!(
            Uuid::parse_str(token.as_str().unwrap())
                .unwrap()
                .get_version_num(),
            4
        );
        assert_eq!(accepted["written"], 0);
        old.handle_binary(b"\x02\0\0\0\x01a");
        assert_eq!(reply(&mut old, Instant::now())["written"], 1);
        old.handle_binary(b"\x02\0\0\0\x01b");

        // An address change can leave the old session running. Even reusing
        // the same wire id on the new channel must not let it write or abort.
        assert_eq!(
            start(&mut next, 1, "a", 4, token.clone()),
            json!({"id":1,"status":"accepted","written":2,"resume":token})
        );
        old.handle_binary(b"\x02\0\0\0\x01X");
        old.control(r#"{"id":1,"action":"abort"}"#);
        old.control(r#"{"id":1,"action":"end"}"#);
        old.expire(Instant::now() + RESUME_TTL);
        old.disconnect();
        drop(old);
        next.handle_binary(b"\x02\0\0\0\x01c");
        // Same-channel recovery also replaces the old id.
        assert_eq!(start(&mut next, 2, "a", 4, token.clone())["written"], 3);
        next.handle_binary(b"\x02\0\0\0\x01X");
        next.handle_binary(b"\x02\0\0\0\x02d");
        next.disconnect();
        let mut h = peer(&next);
        assert_eq!(start(&mut h, 3, "a", 4, token.clone())["written"], 4);
        assert!(!root.join("a").exists());
        h.control(r#"{"id":3,"action":"end"}"#);
        h.disconnect(); // Drop the done reply after publish.
        assert_only_file(&root, "a", b"abcd");
        fs::write(root.join("a"), b"newer").unwrap();
        for id in 4..6 {
            assert_eq!(
                start(&mut h, id, "a", 4, token.clone()),
                json!({"id":id,"status":"done","written":4})
            );
        }
        assert_only_file(&root, "a", b"newer");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn resume_is_scoped_and_rechecks_the_target_at_publish() {
        let (root, mut h) = fixture();
        let token = start(&mut h, 1, "a", 2, json!(true))["resume"].clone();
        let part = root.join(temporary(&h));
        h.handle_binary(b"\x02\0\0\0\x01a");
        h.disconnect();
        let other = tempfile::tempdir().unwrap();
        for wrong in [
            "token",
            "malformed",
            "name",
            "size",
            "directory",
            "disabled",
        ] {
            let mut p = peer(&h);
            if wrong == "disabled" {
                p.settings.allow_upload = false;
            }
            if wrong == "directory" {
                p.settings.upload_dir = Some(other.path().to_owned());
            }
            let attempt = start(
                &mut p,
                1,
                if wrong == "name" { "./a" } else { "a" },
                if wrong == "size" { 3 } else { 2 },
                match wrong {
                    "token" => json!(Uuid::new_v4().to_string()),
                    "malformed" => json!("bad"),
                    _ => token.clone(),
                },
            );
            if wrong == "disabled" {
                assert_eq!(attempt["reason"], "disabled");
            } else {
                assert_eq!(attempt["written"], 0, "{wrong}");
                assert_ne!(attempt["resume"], token);
                p.control(r#"{"id":1,"action":"abort"}"#);
            }
            assert_eq!(fs::read(&part).unwrap(), b"a");
        }
        assert_eq!(start(&mut h, 2, "a", 2, token)["written"], 1);
        h.handle_binary(b"\x02\0\0\0\x02b");
        fs::write(root.join("secret"), b"secret").unwrap();
        std::os::unix::fs::symlink("secret", root.join("a")).unwrap();
        h.control(r#"{"id":2,"action":"end"}"#);
        assert_eq!(reply(&mut h, Instant::now())["reason"], "write_failed");
        assert_eq!(fs::read(root.join("secret")).unwrap(), b"secret");
        assert!(!part.exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn cancel_stall_drop_eviction_expiry_and_shutdown_clean_only_the_owned_part() {
        let (root, mut h) = fixture();
        h.control(r#"{"action":"start","id":1,"name":"lost","size":4,"resume":true}"#);
        h.disconnect();
        assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
        for reason in ["running", "paused", "stalled", "dropped"] {
            let mut p = peer(&h);
            let token = start(&mut p, 1, "a", 2, json!(true))["resume"].clone();
            p.handle_binary(b"\x02\0\0\0\x01a");
            match reason {
                "running" => p.control(r#"{"id":1,"action":"abort"}"#),
                "paused" => p.disconnect(),
                "stalled" => p.expire(Instant::now() + Duration::from_secs(31)),
                _ => drop(p),
            }
            if reason != "running" {
                assert_eq!(start(&mut h, 2, "a", 2, token)["written"], 1, "{reason}");
                h.control(r#"{"id":2,"action":"abort"}"#);
                assert_eq!(reply(&mut h, Instant::now())["reason"], "aborted");
            }
            assert_eq!(fs::read_dir(&root).unwrap().count(), 0, "{reason}");
        }

        let before = Instant::now();
        let mut partials = vec![];
        for _ in 0..=MAX_PARKED {
            start(&mut h, 1, "a", 2, json!(true));
            partials.push(root.join(temporary(&h)));
            h.handle_binary(b"\x02\0\0\0\x01a");
            h.disconnect();
        }
        h.registry
            .lock()
            .unwrap()
            .reap(before + RESUME_TTL - Duration::from_secs(1));
        assert!(!partials[0].exists());
        assert!(partials[1..].iter().all(|p| p.exists()));
        h.registry.lock().unwrap().reap(Instant::now() + RESUME_TTL);
        assert_eq!(fs::read_dir(&root).unwrap().count(), 0);

        let token = start(&mut h, 1, "a", 2, json!(true))["resume"].clone();
        h.handle_binary(b"\x02\0\0\0\x01a");
        h.disconnect();
        start(&mut h, 2, "b", 2, json!(true));
        h.registry.lock().unwrap().shutdown();
        h.disconnect();
        assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
        let mut restarted = FileUploadHandler::new(h.settings.clone(), Arc::default());
        let fresh = start(&mut restarted, 1, "a", 2, token.clone());
        assert_ne!(fresh["resume"], token);
        assert_eq!(fresh["written"], 0);
        restarted.handle_binary(b"\x02\0\0\0\x01ab");
        restarted.control(r#"{"id":1,"action":"end"}"#);
        assert_only_file(&root, "a", b"ab");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn space_check_reserves_only_for_large_files_and_reports_enospc() {
        let (root, mut h) = fixture();
        let size = LEGACY_LIMIT + 1;
        assert_eq!(
            check_space(LEGACY_LIMIT, 0, || panic!("no reserve for small files")),
            Ok(())
        );
        assert_eq!(check_space(size, 0, || Ok(size + RESERVE)), Ok(()));
        assert_eq!(check_space(size, 1, || Ok(size + RESERVE - 1)), Ok(()));
        assert_eq!(
            check_space(size, 0, || Ok(size + RESERVE - 1)),
            Err("no_space")
        );
        assert_eq!(
            start(&mut h, 1, "full", u64::MAX, json!(true))["reason"],
            "no_space"
        );
        assert!(h.active.is_none());
        assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
        h.legacy_control("FILE_UPLOAD_START:old:536870913");
        assert!(h.active.is_none());
        assert_eq!(start(&mut h, 1, "a", 1, json!(true))["status"], "accepted");
        // /dev/full returns a real ENOSPC on write. The substituted fd no
        // longer names the part, so the original inode guard leaves it alone.
        set_writer(
            &h,
            fs::OpenOptions::new()
                .write(true)
                .open("/dev/full")
                .unwrap(),
        );
        h.handle_binary(b"\x02\0\0\0\x01x");
        assert_eq!(reply(&mut h, Instant::now())["reason"], "no_space");
        assert!(!root.join("a").exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn receives_more_than_512_mib_and_publishes_only_after_end() {
        use std::io::Read;
        let (root, mut h) = fixture();
        let size = LEGACY_LIMIT + 1;
        let accepted = start(&mut h, 1, "large", size, json!(true));
        assert_eq!(accepted["status"], "accepted", "{accepted}");
        let mut chunk = vec![0x5a; 32 * 1024 + 5];
        chunk[..5].copy_from_slice(b"\x02\0\0\0\x01");
        for _ in 0..LEGACY_LIMIT / (32 * 1024) {
            h.handle_binary(&chunk);
        }
        h.handle_binary(b"\x02\0\0\0\x01!");
        assert_eq!(reply(&mut h, Instant::now())["written"], size);
        assert!(!root.join("large").exists());
        h.control(r#"{"id":1,"action":"end"}"#);
        assert_eq!(reply(&mut h, Instant::now())["status"], "done");
        assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
        let mut file = File::open(root.join("large")).unwrap();
        assert_eq!(file.metadata().unwrap().len(), size);
        let mut data = [0; 32 * 1024];
        for _ in 0..LEGACY_LIMIT / (32 * 1024) {
            file.read_exact(&mut data).unwrap();
            assert_eq!(data, chunk[5..]);
        }
        file.read_exact(&mut data[..1]).unwrap();
        assert_eq!(data[0], b'!');
        fs::remove_dir_all(root).unwrap();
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
            let tmp = root.join(temporary(&h));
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
                    set_writer(&h, File::open(&tmp).unwrap());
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
        let tmp = root.join(temporary(&h));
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
