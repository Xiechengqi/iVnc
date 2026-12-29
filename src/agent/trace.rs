use serde_json::json;
use std::{
    borrow::Cow,
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc, OnceLock,
    },
    time::Instant,
};

#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};

static CURRENT: OnceLock<Arc<State>> = OnceLock::new();

pub(crate) struct State {
    root: PathBuf,
    enabled: AtomicBool,
    next: AtomicUsize,
}

pub(crate) fn current() -> Option<Arc<State>> {
    CURRENT.get().cloned()
}

fn write(state: &State, name: &str, data: &[u8], append: bool) {
    if !state.enabled.load(Ordering::SeqCst) {
        return;
    }
    let path = state.root.join(name);
    let mut options = OpenOptions::new();
    options.write(true).create(true);
    if append {
        options.append(true);
    } else {
        options.truncate(true);
    }
    #[cfg(unix)]
    options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    let result = options
        .open(&path)
        .and_then(|mut file| file.write_all(data));
    if let Err(error) = result {
        if state.enabled.swap(false, Ordering::SeqCst) {
            log::warn!(
                "AI trace disabled: cannot write {}: {error}",
                path.display()
            );
        }
    }
}

fn clock(at: Instant) -> f64 {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    if unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) } != 0 {
        return 0.0;
    }
    ts.tv_sec as f64 + ts.tv_nsec as f64 * 1e-9 - at.elapsed().as_secs_f64()
}

fn directory(path: &Path) -> Result<(), String> {
    use std::io::ErrorKind;
    if path.as_os_str().is_empty() {
        return Err("IVNC_AGENT_TRACE is empty".into());
    }
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if !meta.is_dir() || meta.file_type().is_symlink() {
                return Err("trace path is not a directory".into());
            }
            #[cfg(unix)]
            {
                if meta.uid() != unsafe { libc::geteuid() } {
                    return Err("trace directory belongs to another user".into());
                }
                if meta.permissions().mode() & 0o077 != 0 {
                    return Err("trace directory is open to group or others".into());
                }
            }
        }
        Err(error) if error.kind() == ErrorKind::NotFound => {
            let mut builder = fs::DirBuilder::new();
            builder.recursive(true);
            #[cfg(unix)]
            builder.mode(0o700);
            builder
                .create(path)
                .map_err(|error| format!("cannot create trace directory: {error}"))?;
            #[cfg(unix)]
            fs::set_permissions(path, fs::Permissions::from_mode(0o700))
                .map_err(|error| format!("cannot protect trace directory: {error}"))?;
        }
        Err(error) => return Err(format!("cannot inspect trace directory: {error}")),
    }
    Ok(())
}

/// Enables tracing for the manager process. Workers do not inherit the variable;
/// if one is started in another way it is not a manager and never calls this.
pub fn init() {
    let Some(root) = std::env::var_os("IVNC_AGENT_TRACE") else {
        return;
    };
    if let Some(state) = State::open(root.into()) {
        let _ = CURRENT.set(state);
    }
}

pub(crate) struct Attempt {
    state: Arc<State>,
    pub(crate) number: usize,
    key: Option<String>,
}

fn redacted<'a>(data: &'a [u8], key: Option<&str>) -> Cow<'a, [u8]> {
    let Some(key) = key.filter(|key| !key.is_empty()) else {
        return Cow::Borrowed(data);
    };
    let needle = key.as_bytes();
    if needle.len() > data.len() {
        return Cow::Borrowed(data);
    }
    let mut out = Vec::with_capacity(data.len());
    let mut at = 0;
    let mut found = false;
    while let Some(offset) = data[at..]
        .windows(needle.len())
        .position(|window| window == needle)
    {
        found = true;
        let end = at + offset;
        out.extend_from_slice(&data[at..end]);
        out.extend_from_slice(b"[redacted]");
        at = end + needle.len();
    }
    if !found {
        return Cow::Borrowed(data);
    }
    out.extend_from_slice(&data[at..]);
    Cow::Owned(out)
}

impl Attempt {
    fn name(&self, suffix: &str) -> String {
        format!("{}.{suffix}", self.number)
    }

    pub(crate) fn append(&self, suffix: &str, data: &[u8]) {
        let data = redacted(data, self.key.as_deref());
        write(&self.state, &self.name(suffix), &data, true);
    }
}

impl Drop for Attempt {
    fn drop(&mut self) {
        self.append("end", clock(Instant::now()).to_string().as_bytes());
    }
}

impl State {
    pub(crate) fn open(root: PathBuf) -> Option<Arc<Self>> {
        if let Err(error) = directory(&root) {
            log::warn!("AI trace disabled: {error}");
            return None;
        }
        Some(Arc::new(Self {
            root,
            enabled: AtomicBool::new(true),
            next: AtomicUsize::new(0),
        }))
    }

    pub(crate) fn begin(
        self: &Arc<Self>,
        task: u64,
        turn: u64,
        body: &[u8],
        key: Option<&str>,
        backup_of: Option<usize>,
    ) -> Option<Attempt> {
        if !self.enabled.load(Ordering::SeqCst) {
            return None;
        }
        let number = self.next.fetch_add(1, Ordering::SeqCst) + 1;
        let attempt = Attempt {
            state: Arc::clone(self),
            number,
            key: key.map(str::to_owned),
        };
        write(self, &attempt.name("body"), &redacted(body, key), false);
        let mut meta = json!({
            "task": task,
            "turn": turn,
            "attempt": number,
            "at": clock(Instant::now()),
        });
        if let Some(primary) = backup_of {
            meta["backup_of"] = json!(primary);
        }
        write(
            self,
            &attempt.name("meta"),
            meta.to_string().as_bytes(),
            false,
        );
        Some(attempt)
    }
}

pub(crate) fn timing(task: u64, turn: u64, fields: [Option<Instant>; 6]) {
    let Some(state) = CURRENT.get().filter(|s| s.enabled.load(Ordering::SeqCst)) else {
        return;
    };
    let names = [
        "picture_ready",
        "request_sent",
        "response_headers",
        "first_text",
        "first_command_complete",
        "first_command_result",
    ];
    let mut row = serde_json::Map::new();
    for (name, at) in names.into_iter().zip(fields) {
        row.insert(name.into(), json!(at.map(clock)));
    }
    let Ok(data) = serde_json::to_vec(&row) else {
        return;
    };
    write(state, &format!("t{task}-{turn}.timing"), &data, false);
}

#[cfg(test)]
pub(crate) fn test_dir() -> PathBuf {
    let root = std::env::temp_dir().join(format!("ivnc-trace-{}", uuid::Uuid::new_v4()));
    directory(&root).unwrap();
    root
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_or_foreign_directories_are_rejected() {
        let root = test_dir();
        fs::set_permissions(&root, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(directory(&root).is_err());
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
        assert!(directory(&root).is_ok());
        let missing = root.join("new");
        assert!(directory(&missing).is_ok());
        assert_eq!(
            fs::metadata(&missing).unwrap().permissions().mode() & 0o777,
            0o700
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn files_are_private_and_errors_disable_tracing() {
        let root = test_dir();
        let state = State::open(root.clone()).unwrap();
        let body = br#"{"safe":true}"#;
        let attempt = state
            .begin(7, 3, body, Some("unit-secret"), None)
            .expect("tracing active");
        attempt.append("text", b"reply");
        attempt.append("usage", b"unit-secret");
        assert_eq!(
            fs::read(root.join(format!("{}.usage", attempt.number))).unwrap(),
            b"[redacted]"
        );
        let meta = root.join(format!("{}.meta", attempt.number));
        assert!(meta.is_file());
        assert_eq!(meta.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        let text = root.join(format!("{}.text", attempt.number));
        fs::remove_file(&text).unwrap();
        fs::create_dir(&text).unwrap();
        attempt.append("text", b"write error");
        drop(attempt);
        assert!(state.begin(7, 4, body, None, None).is_none());
        let _ = fs::remove_dir_all(root);
    }
}
