//! One non-recursive inotify instance per viewed desktop. A worker watches
//! only its own Downloads. No polling of directory contents or per-viewer scan.
use super::files::{self, Entry, Folder};
use crate::web::SharedState;
use nix::sys::inotify::{AddWatchFlags as Flags, InitFlags, Inotify, WatchDescriptor};
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::PathBuf,
    sync::{atomic::Ordering, Arc, Mutex},
    time::{Duration, SystemTime},
};
use tokio::sync::broadcast;

type Batch = Arc<Vec<(SystemTime, Entry)>>;

#[derive(Default)]
pub(crate) struct Watch(Mutex<Option<Active>>);

struct Active {
    tx: broadcast::Sender<Batch>,
    writing: Arc<Mutex<HashSet<PathBuf>>>,
}

pub(crate) struct Notices {
    since: SystemTime,
    events: broadcast::Receiver<Batch>,
}

impl Watch {
    // A slow writer may stay open between chunks much longer than QUIET.
    pub(super) fn writing(&self) -> HashSet<PathBuf> {
        let active = self.0.lock().unwrap();
        active
            .as_ref()
            .filter(|a| a.tx.receiver_count() > 0)
            .map(|a| a.writing.lock().unwrap().clone())
            .unwrap_or_default()
    }

    pub fn subscribe(&self, state: &Arc<SharedState>) -> Option<Notices> {
        if !files::enabled(state) {
            return None;
        }
        let since = SystemTime::now();
        let mut active = self.0.lock().unwrap();
        if let Some(a) = active.as_ref().filter(|a| a.tx.receiver_count() > 0) {
            return Some(Notices {
                since,
                events: a.tx.subscribe(),
            });
        }
        let (tx, events) = broadcast::channel(8);
        let writing = Arc::default();
        *active = Some(Active {
            tx: tx.clone(),
            writing: Arc::clone(&writing),
        });
        let state = state.clone();
        tokio::spawn(async move {
            let mut monitor = match Monitor::new(writing, since) {
                Ok(m) => m,
                Err(e) => {
                    log::warn!("Download notifications unavailable: {e}");
                    return;
                }
            };
            while tx.receiver_count() > 0 {
                let shared = state.clone();
                let Ok(next) = tokio::task::spawn_blocking(move || {
                    let generation = shared.apps_generation.load(Ordering::Relaxed);
                    if monitor.generation != Some(generation) {
                        monitor.folders = files::folders(&shared);
                        monitor.generation = Some(generation);
                    }
                    monitor.poll();
                    monitor
                })
                .await
                else {
                    break;
                };
                monitor = next;
                if !monitor.ready.is_empty() {
                    let _ = tx.send(Arc::new(std::mem::take(&mut monitor.ready)));
                }
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
        });
        Some(Notices { since, events })
    }
}

pub(crate) async fn notice(subscription: &mut Option<Notices>) -> String {
    if let Some(sub) = subscription {
        loop {
            match sub.events.recv().await {
                Ok(batch) => {
                    let mut files = batch.iter().filter(|(time, _)| *time > sub.since);
                    if let Some((_, file)) = files.next() {
                        let count = 1 + files.count();
                        return format!(
                            "download,{}",
                            serde_json::json!({
                                "count":count, "file":(count==1).then_some(file)
                            })
                        );
                    }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(_) => break,
            }
        }
    }
    std::future::pending().await
}

struct Monitor {
    notify: Inotify,
    since: SystemTime,
    watched: HashMap<WatchDescriptor, PathBuf>,
    generation: Option<u64>,
    folders: Vec<Folder>,
    writing: Arc<Mutex<HashSet<PathBuf>>>,
    pending: HashSet<(WatchDescriptor, String)>,
    upload: HashSet<u32>,
    published: HashSet<(WatchDescriptor, String)>,
    ready: Vec<(SystemTime, Entry)>,
}

impl Monitor {
    fn new(writing: Arc<Mutex<HashSet<PathBuf>>>, since: SystemTime) -> nix::Result<Self> {
        Ok(Self {
            notify: Inotify::init(InitFlags::IN_NONBLOCK | InitFlags::IN_CLOEXEC)?,
            since,
            watched: HashMap::new(),
            writing,
            generation: None,
            folders: Vec::new(),
            pending: HashSet::new(),
            upload: HashSet::new(),
            published: HashSet::new(),
            ready: Vec::new(),
        })
    }

    fn poll(&mut self) {
        let mut roots = HashMap::new();
        for folder in &self.folders {
            let Ok(dir) = files::directory(&folder.path) else {
                continue;
            };
            let path = files::pinned(&dir);
            // Adding an existing watch returns the same descriptor. Re-resolve
            // roots in case an application was reset or a folder replaced.
            if let Ok(wd) = self.notify.add_watch(
                path.as_path(),
                Flags::IN_CLOSE_WRITE
                    | Flags::IN_MOVE
                    | Flags::IN_CREATE
                    | Flags::IN_MODIFY
                    | Flags::IN_DELETE,
            ) {
                // An app may create Downloads and save its first file between
                // polls. Install the watch before checking for missed writes.
                if !self.watched.contains_key(&wd)
                    && dir
                        .metadata()
                        .is_ok_and(|m| files::changed(&m) > self.since)
                {
                    if let Ok(entries) = fs::read_dir(path) {
                        for entry in entries.flatten() {
                            let Ok(name) = entry.file_name().into_string() else {
                                continue;
                            };
                            if !name.starts_with('.')
                                && entry.metadata().is_ok_and(|m| {
                                    m.is_file()
                                        && files::changed(&m) > self.since
                                        && !crate::file_upload::recently_uploaded(&m)
                                })
                            {
                                self.pending.insert((wd, name));
                            }
                        }
                    }
                }
                roots.insert(wd, (folder, dir));
            }
        }
        self.watched.retain(|wd, path| {
            if roots.contains_key(wd) {
                return true;
            }
            let _ = self.notify.rm_watch(*wd);
            self.writing
                .lock()
                .unwrap()
                .retain(|p| p.parent() != Some(path));
            false
        });
        for (wd, (folder, _)) in &roots {
            self.watched
                .entry(*wd)
                .or_insert_with(|| folder.path.clone());
        }
        // Bound work even when an application is writing continuously.
        for _ in 0..256 {
            let Ok(events) = self.notify.read_events() else {
                break;
            };
            for event in events {
                if event.mask.contains(Flags::IN_Q_OVERFLOW) {
                    // The close of a file may be among the lost events. One
                    // still being written reports its next write.
                    for path in self.writing.lock().unwrap().drain() {
                        let wd = roots
                            .iter()
                            .find(|(_, (folder, _))| path.parent() == Some(&folder.path));
                        let name = path.file_name().and_then(|n| n.to_str());
                        if let (Some((wd, _)), Some(name)) = (wd, name) {
                            self.pending.insert((*wd, name.to_owned()));
                        }
                    }
                    continue;
                }
                if event.mask.contains(Flags::IN_ISDIR) || !roots.contains_key(&event.wd) {
                    continue;
                }
                let Some(name) = event.name.and_then(|s| s.into_string().ok()) else {
                    continue;
                };
                // Uploads rename a private .part and then close it under its
                // final name. Both events reach the manager and the worker.
                if event.mask.contains(Flags::IN_MOVED_FROM)
                    && name.starts_with(".ivnc-upload-")
                    && name.ends_with(".part")
                {
                    self.upload.insert(event.cookie);
                }
                if name.starts_with('.') {
                    continue;
                }
                let path = roots[&event.wd].0.path.join(&name);
                let key = (event.wd, name);
                self.pending.remove(&key);
                {
                    let mut writing = self.writing.lock().unwrap();
                    if event.mask.contains(Flags::IN_MODIFY) {
                        writing.insert(path);
                    } else {
                        writing.remove(&path);
                    }
                }
                if event.mask.contains(Flags::IN_MOVED_TO) && self.upload.remove(&event.cookie) {
                    self.published.insert(key);
                    continue;
                }
                if self.published.remove(&key) && event.mask.contains(Flags::IN_CLOSE_WRITE) {
                    continue;
                }
                // WebKit publishes with link(2), which generates CREATE.
                // Direct writes must close before the quiet period can finish.
                if event
                    .mask
                    .intersects(Flags::IN_CLOSE_WRITE | Flags::IN_MOVED_TO | Flags::IN_CREATE)
                {
                    self.pending.insert(key);
                }
            }
        }
        if self.upload.len() > 4096 {
            self.upload.clear();
        }
        if self.published.len() > 4096 {
            self.published.clear();
        }
        self.pending.retain(|(wd, name)| {
            let Some((folder, dir)) = roots.get(wd) else {
                return false;
            };
            let Ok(meta) = fs::symlink_metadata(files::pinned(dir).join(name)) else {
                return false;
            };
            let changed = files::changed(&meta);
            if changed.elapsed().is_ok_and(|age| age < files::QUIET) {
                return true;
            }
            if let Some(file) = Entry::new(folder, name, &meta) {
                self.ready.push((changed, file));
            }
            false
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn first_save_in_a_new_directory_is_not_lost_or_confused_with_an_upload() {
        use crate::file_upload::{FileUploadHandler, FileUploadSettings};
        let folder = super::super::tests::folder();
        let path = &folder.path;
        fs::remove_dir(path).unwrap();
        let mut monitor = Monitor::new(Arc::default(), SystemTime::now()).unwrap();
        monitor.folders.push(folder.clone());
        monitor.poll();
        std::thread::sleep(Duration::from_millis(20));
        let mut upload = FileUploadHandler::new(
            FileUploadSettings {
                upload_dir: Some(path.clone()),
                allow_upload: true,
            },
            Arc::default(),
        );
        upload.legacy_control("FILE_UPLOAD_START:sent:1");
        upload.handle_binary(&[1, b'x']);
        upload.legacy_control("FILE_UPLOAD_END:sent");
        assert_eq!(fs::read(path.join("sent")).unwrap(), b"x");
        fs::write(path.join("first"), "saved").unwrap();
        monitor.poll();
        std::thread::sleep(files::QUIET + Duration::from_millis(50));
        monitor.poll();
        assert_eq!(monitor.ready.len(), 1);
        assert_eq!(
            serde_json::to_value(&monitor.ready[0].1).unwrap()["name"],
            "first"
        );
        fs::remove_dir_all(path).unwrap();
        monitor.poll();
        assert!(monitor.watched.is_empty());
    }

    #[test]
    fn a_file_closed_during_an_event_overflow_is_not_hidden() {
        let folder = super::super::tests::folder();
        let mut monitor = Monitor::new(Arc::default(), SystemTime::now()).unwrap();
        monitor.folders.push(folder.clone());
        monitor.poll();
        std::thread::sleep(Duration::from_millis(20));
        let mut files = ["a", "b"].map(|n| fs::File::create(folder.path.join(n)).unwrap());
        // Alternate writers, since the kernel merges repeated events.
        let limit = fs::read_to_string("/proc/sys/fs/inotify/max_queued_events").unwrap();
        for _ in 0..limit.trim().parse::<usize>().unwrap() / 2 + 10 {
            for file in &mut files {
                file.write_all(b"x").unwrap();
            }
        }
        drop(files);
        monitor.poll();
        std::thread::sleep(files::QUIET + Duration::from_millis(50));
        monitor.poll();
        assert!(monitor.writing.lock().unwrap().is_empty());
        assert_eq!(monitor.ready.len(), 2);
        fs::remove_dir_all(&folder.path).unwrap();
    }

    #[tokio::test]
    async fn ignores_existing_uploads_growing_and_placeholders_then_batches_once() {
        let folder = super::super::tests::folder();
        let path = &folder.path;
        // A concurrent fork can delay CLOSE_WRITE for an inherited descriptor until after the watch starts.
        let staging = super::super::tests::folder();
        let old = staging.path.join("old");
        fs::write(&old, "old").unwrap();
        fs::hard_link(old, path.join("old")).unwrap();
        let mut monitor = Monitor::new(Arc::default(), SystemTime::now()).unwrap();
        monitor.folders.push(folder.clone());
        monitor.poll();
        let first = SystemTime::now();
        tokio::time::sleep(Duration::from_millis(20)).await;
        let mut growing = fs::File::create(path.join("open")).unwrap();
        growing.write_all(b"writing").unwrap();
        fs::write(path.join("reserved"), "").unwrap();
        fs::write(path.join("incomplete.crdownload"), "partial").unwrap();
        let tmp = path.join(".ivnc-upload-test.part");
        let mut upload = fs::File::create(&tmp).unwrap();
        upload.write_all(b"uploaded").unwrap();
        fs::rename(tmp, path.join("upload")).unwrap();
        monitor.poll();
        drop(upload);
        fs::write(path.join("first"), "1").unwrap();
        fs::rename(path.join("incomplete.crdownload"), path.join("second")).unwrap();
        monitor.poll();
        assert!(monitor.ready.is_empty());
        let late = SystemTime::now();
        tokio::time::sleep(files::QUIET + Duration::from_millis(50)).await;
        monitor.poll();
        assert!(monitor.writing.lock().unwrap().contains(&path.join("open")));
        assert_eq!(monitor.ready.len(), 2, "{:?}", monitor.ready);
        let (sender, events) = broadcast::channel(4);
        let mut early = Some(Notices {
            since: first,
            events,
        });
        let mut reconnected = Some(Notices {
            since: late,
            events: sender.subscribe(),
        });
        sender
            .send(Arc::new(std::mem::take(&mut monitor.ready)))
            .unwrap();
        let batch = notice(&mut early).await;
        assert!(batch.contains("\"count\":2"));
        monitor.poll();
        assert!(monitor.ready.is_empty());
        growing.write_all(b"done").unwrap();
        drop(growing);
        monitor.poll();
        tokio::time::sleep(files::QUIET + Duration::from_millis(50)).await;
        monitor.poll();
        assert!(monitor.writing.lock().unwrap().is_empty());
        assert_eq!(monitor.ready.len(), 1);
        sender.send(Arc::new(monitor.ready)).unwrap();
        let text = notice(&mut reconnected).await;
        assert!(text.contains("\"name\":\"open\""));
        fs::remove_dir_all(path).unwrap();
        fs::remove_dir_all(staging.path).unwrap();
    }
}
