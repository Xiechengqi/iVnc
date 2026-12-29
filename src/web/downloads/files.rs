//! The worker has one root, fixed by its launch description. Only the main
//! desktop can select another root, by an id from the local application store.
use crate::{apps::app::AppType, remote, web::SharedState};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    ffi::CString,
    fs::{self, File, Metadata},
    io,
    os::unix::{
        ffi::OsStrExt,
        fs::{MetadataExt, OpenOptionsExt},
        io::{AsRawFd, FromRawFd},
    },
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const LIMIT: usize = 200;
pub(super) const QUIET: Duration = Duration::from_millis(700);

pub fn enabled(state: &SharedState) -> bool {
    state
        .config
        .input
        .file_transfers
        .iter()
        .any(|dir| dir.trim().eq_ignore_ascii_case("download"))
}

#[derive(Clone)]
pub(super) struct Folder {
    pub path: PathBuf,
    pub app: Option<String>,
    pub label: Option<String>,
}

pub(super) fn folders(state: &SharedState) -> Vec<Folder> {
    let mut result = Vec::new();
    if let Some(path) = crate::file_upload::resolve_upload_dir(&state.config.input.upload_dir) {
        result.push(Folder {
            path,
            app: None,
            label: None,
        });
    }
    if !remote::worker::is_worker() {
        if let Some(apps) = state.apps_state().and_then(|a| a.store.list().ok()) {
            for app in apps {
                if app.app_type != AppType::DesktopApp || !remote::valid_id(&app.id) {
                    continue;
                }
                let path = crate::paths::app_home(&app.id).join("Downloads");
                if result.first().is_some_and(|dir| dir.path == path) {
                    continue;
                }
                result.push(Folder {
                    path,
                    app: Some(app.id),
                    label: Some(app.name),
                });
            }
        }
    }
    result
}

fn valid(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 255
        && !name.starts_with('.')
        && !name.contains(['/', '\\', '\0'])
        && !["crdownload", "part", "partial", "download"]
            .iter()
            .any(|ext| {
                name.rsplit_once('.')
                    .is_some_and(|(_, suffix)| suffix.eq_ignore_ascii_case(ext))
            })
}

// A URL-safe, single-component identifier. Decoded once, including for
// literal percent signs in names. It conveys no authority over a directory.
pub(super) fn decode(id: &str) -> Option<String> {
    if id.len() > 340 {
        return None;
    }
    String::from_utf8(URL_SAFE_NO_PAD.decode(id).ok()?)
        .ok()
        .filter(|n| valid(n))
}

fn open_at(parent: &File, name: &std::ffi::OsStr, flags: i32) -> io::Result<File> {
    let name = CString::new(name.as_bytes())?;
    // SAFETY: both arguments are live. openat returns an owned descriptor on success.
    let fd = unsafe {
        libc::openat(
            parent.as_raw_fd(),
            name.as_ptr(),
            flags | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { File::from_raw_fd(fd) })
}

// As for uploads, only the folder itself may not be a link. A home directory
// is often reached through one.
pub(super) fn directory(path: &Path) -> io::Result<File> {
    fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_PATH | libc::O_NOFOLLOW)
        .open(path)
}

pub(super) fn pinned(dir: &File) -> PathBuf {
    PathBuf::from(format!("/proc/self/fd/{}", dir.as_raw_fd()))
}

fn regular(meta: &Metadata) -> bool {
    meta.is_file() && meta.nlink() == 1 && meta.len() > 0
}

pub(super) fn changed(meta: &Metadata) -> SystemTime {
    UNIX_EPOCH + Duration::new(meta.ctime().max(0) as u64, meta.ctime_nsec() as u32)
}

pub(super) fn ready(meta: &Metadata) -> bool {
    regular(meta) && changed(meta).elapsed().is_ok_and(|age| age >= QUIET)
}

pub(super) fn open(dir: &File, name: &str) -> Option<(File, Metadata)> {
    if !valid(name) {
        return None;
    }
    // Pin the inode without opening a possible device for reading. Reopen
    // this descriptor, so replacing the directory entry cannot swap it out.
    let entry = open_at(dir, name.as_ref(), libc::O_PATH).ok()?;
    if !ready(&entry.metadata().ok()?) {
        return None;
    }
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(pinned(&entry))
        .ok()?;
    let meta = file.metadata().ok()?;
    ready(&meta).then_some((file, meta))
}

pub(super) fn etag(meta: &Metadata) -> String {
    let mut hash = Sha256::new();
    for field in [
        meta.dev(),
        meta.ino(),
        meta.len(),
        meta.mtime() as u64,
        meta.mtime_nsec() as u64,
        meta.ctime() as u64,
        meta.ctime_nsec() as u64,
    ] {
        hash.update(field.to_le_bytes());
    }
    format!("\"{:x}\"", hash.finalize())
}

#[derive(Serialize, Clone, Debug)]
pub(super) struct Entry {
    id: String,
    name: String,
    size: u64,
    modified: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    app: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    label: Option<String>,
}

impl Entry {
    pub(super) fn new(folder: &Folder, name: &str, meta: &Metadata) -> Option<Self> {
        if !valid(name) || !ready(meta) {
            return None;
        }
        Some(Self {
            id: URL_SAFE_NO_PAD.encode(name),
            name: name.to_owned(),
            size: meta.len(),
            modified: meta
                .mtime()
                .saturating_mul(1000)
                .saturating_add(meta.mtime_nsec() / 1_000_000),
            app: folder.app.clone(),
            label: folder.label.clone(),
        })
    }
}

#[derive(Default, Serialize)]
pub(super) struct Listing {
    files: Vec<Entry>,
    folders: bool,
    truncated: bool,
}

impl Listing {
    fn trim(&mut self) {
        self.files.sort_unstable_by(|a, b| {
            b.modified
                .cmp(&a.modified)
                .then_with(|| a.name.cmp(&b.name))
                .then_with(|| a.app.cmp(&b.app))
        });
        self.truncated |= self.files.len() > LIMIT;
        self.files.truncate(LIMIT);
    }

    pub(super) fn read(roots: &[Folder], writing: &HashSet<PathBuf>) -> Self {
        let mut out = Listing::default();
        for folder in roots {
            let Ok(dir) = directory(&folder.path) else {
                continue;
            };
            let Ok(entries) = fs::read_dir(pinned(&dir)) else {
                continue;
            };
            for item in entries.flatten() {
                let Ok(name) = item.file_name().into_string() else {
                    continue;
                };
                if name.starts_with('.')
                    || (!writing.is_empty() && writing.contains(&folder.path.join(&name)))
                {
                    continue;
                }
                // DirEntry::metadata does not follow symlinks.
                let Ok(meta) = item.metadata() else { continue };
                out.folders |= meta.is_dir();
                if let Some(file) = Entry::new(folder, &name, &meta) {
                    out.files.push(file);
                    if out.files.len() == LIMIT * 2 {
                        out.trim();
                    }
                }
            }
        }
        out.trim();
        out
    }
}
