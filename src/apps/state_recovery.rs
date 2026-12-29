//! Only the monitor, startup and shutdown touch the file, on blocking threads.
//! Process transitions and the shutdown barrier only touch the in-memory list.
use crate::proxy_panel::BUILTIN_MIAO_ID;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::Notify;

const EXIT_GRACE: Duration = Duration::from_secs(5);
const STABLE: Duration = Duration::from_secs(60);
const MAX_ATTEMPTS: u32 = 3;

#[derive(Serialize, Deserialize, Debug, Default)]
struct AppRunningState {
    app_ids: Vec<String>,
    timestamp: u64,
    #[serde(default)]
    attempts: u32,
}

fn timestamp() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or_else(
        |_| {
            log::warn!("System clock is before the Unix epoch");
            0
        },
        |d| d.as_secs(),
    )
}

impl AppRunningState {
    fn load(path: &Path) -> Result<Self, String> {
        let bytes = match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(format!("Cannot read {}: {e}", path.display())),
        };
        let state: Self = serde_json::from_slice(&bytes)
            .map_err(|e| format!("Invalid running app state in {}: {e}", path.display()))?;
        if state.timestamp > timestamp() {
            log::warn!("Running app state is dated in the future, ignoring clock change");
        }
        Ok(state)
    }

    fn save(&self, path: &Path) -> Result<(), String> {
        let bytes = serde_json::to_vec_pretty(self).map_err(|e| e.to_string())?;
        crate::remote::store::private_write(path, &bytes)
            .map_err(|e| format!("Cannot save {}: {e}", path.display()))
    }
}

#[derive(Default)]
struct Running {
    // None means running, starting, or waiting for a watchdog restart.
    apps: BTreeMap<String, Option<Instant>>,
    // Remember launches until autostart finishes, even if the app has closed.
    started_during_init: BTreeSet<String>,
    restored: Option<Instant>,
    frozen: bool,
}

impl Running {
    fn expire(&mut self, now: Instant) {
        if !self.frozen {
            self.apps.retain(|_, gone| {
                gone.is_none_or(|since| now.saturating_duration_since(since) < EXIT_GRACE)
            });
        }
    }
}

pub(super) struct Recovery {
    path: PathBuf,
    // Also used by request_shutdown. Never hold across I/O or process waits.
    running: Mutex<Running>,
    // Only blocking writers take this lock. Take it *before* snapshotting so
    // an older monitor pass can never overwrite the final shutdown snapshot.
    saved: Mutex<AppRunningState>,
    wake: Notify,
}

impl Recovery {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            running: Default::default(),
            saved: Default::default(),
            wake: Notify::new(),
        }
    }

    /// Register under the app's operation lock, just before spawning. Either
    /// shutdown will wait for that operation to stop the app, or we won't spawn.
    pub fn started(&self, id: &str) -> bool {
        let mut running = self.running.lock().unwrap();
        if running.frozen || id == BUILTIN_MIAO_ID {
            return false;
        }
        if running.restored.is_none() {
            running.started_during_init.insert(id.to_owned());
        }
        running.apps.insert(id.to_owned(), None);
        self.wake.notify_one();
        true
    }

    pub fn started_during_init(&self, id: &str) -> bool {
        self.running
            .lock()
            .unwrap()
            .started_during_init
            .contains(id)
    }

    pub fn stopped(&self, id: &str) {
        let mut running = self.running.lock().unwrap();
        if !running.frozen && running.apps.remove(id).is_some() {
            self.wake.notify_one();
        }
    }

    // systemd may signal every child just before it signals the manager.
    pub fn exited(&self, id: &str, now: Instant) {
        let mut running = self.running.lock().unwrap();
        if !running.frozen {
            if let Some(gone @ None) = running.apps.get_mut(id) {
                *gone = Some(now);
                self.wake.notify_one();
            }
        }
    }

    pub fn frozen(&self) -> bool {
        self.running.lock().unwrap().frozen
    }

    pub fn freeze(&self, now: Instant) {
        let mut running = self.running.lock().unwrap();
        running.expire(now);
        running.frozen = true;
    }

    pub fn ids(&self, now: Instant) -> Vec<String> {
        let mut running = self.running.lock().unwrap();
        running.expire(now);
        running.apps.keys().cloned().collect()
    }

    /// Charge the attempt durably before launching even the first application.
    pub fn prepare(&self, store: &super::store::AppStore) -> Result<Vec<String>, String> {
        let mut saved = self.saved.lock().unwrap();
        if self.frozen() {
            return Ok(Vec::new());
        }
        let mut state = AppRunningState::load(&self.path)?;
        if !state.app_ids.is_empty() {
            state.app_ids.retain(|id| id != BUILTIN_MIAO_ID);
            state.app_ids.sort_unstable();
            state.app_ids.dedup();
            if state.app_ids.is_empty() {
                state.attempts = 0;
            } else if state.attempts >= MAX_ATTEMPTS {
                let names: Vec<_> = state
                    .app_ids
                    .iter()
                    .map(|id| store.get(id).map_or_else(|_| id.clone(), |app| app.name))
                    .collect();
                log::warn!(
                    "Skipping app restore after {} unsuccessful attempts, starting fresh: {:?}",
                    state.attempts,
                    names
                );
                state.app_ids.clear();
                state.attempts = 0;
            } else {
                state.attempts += 1;
            }
            state.timestamp = timestamp();
            state.save(&self.path)?;
        }
        *saved = state;
        // The file compares sets by ID, but launches follow creation order,
        // independent of the user's taskbar order. Report deleted IDs too.
        let mut pending: BTreeSet<_> = saved.app_ids.iter().cloned().collect();
        let mut ids = Vec::new();
        if !pending.is_empty() {
            for app in store.list()? {
                if pending.remove(&app.id) {
                    ids.push(app.id);
                }
            }
            ids.extend(pending);
        }
        Ok(ids)
    }

    pub fn enable(&self, restored: Instant) {
        let mut running = self.running.lock().unwrap();
        if running.frozen {
            return;
        }
        running.started_during_init.clear();
        running.restored = Some(restored);
        self.wake.notify_one();
    }

    /// Wake even if a clipboard request is waiting when a deadline falls due.
    pub async fn changed(&self, since: Instant) {
        let deadline = {
            let running = self.running.lock().unwrap();
            running
                .apps
                .values()
                .flatten()
                .map(|t| *t + EXIT_GRACE)
                .chain(running.restored.map(|t| t + STABLE))
                .filter(|t| *t > since)
                .min()
        };
        if let Some(at) = deadline {
            tokio::select! {
                _ = self.wake.notified() => {}
                _ = tokio::time::sleep_until(at.into()) => {}
            }
        } else {
            self.wake.notified().await;
        }
    }

    pub fn sync(&self, now: Instant) -> Result<(), String> {
        let mut saved = self.saved.lock().unwrap();
        let (restored, frozen) = {
            let running = self.running.lock().unwrap();
            (running.restored, running.frozen)
        };
        let app_ids = if restored.is_some() {
            self.ids(now)
        } else if frozen {
            // Shutdown can precede even prepare(). Keep the complete old list.
            *saved = AppRunningState::load(&self.path)?;
            saved.app_ids.clone()
        } else {
            return Ok(());
        };
        let attempts = if frozen
            || restored.is_some_and(|t| now.saturating_duration_since(t) >= STABLE)
            || app_ids.is_empty()
        {
            0
        } else {
            saved.attempts
        };
        if app_ids != saved.app_ids || attempts != saved.attempts {
            let state = AppRunningState {
                app_ids,
                attempts,
                timestamp: timestamp(),
            };
            state.save(&self.path)?;
            *saved = state;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apps::store::AppStore;
    use std::fs;
    use std::os::unix::fs::MetadataExt;

    fn state_path() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ivnc-recovery-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&dir).unwrap();
        dir.join("app_running_state.json")
    }

    #[test]
    fn starts_stops_grace_and_idle_passes() {
        let path = state_path();
        let recovery = Recovery::new(path.clone());
        let now = Instant::now();
        recovery.enable(now);
        recovery.started("first");
        recovery.started("second");
        recovery.started(BUILTIN_MIAO_ID);
        recovery.sync(now).unwrap();
        let read = || AppRunningState::load(&path).unwrap().app_ids;
        assert_eq!(read(), ["first", "second"]);
        let original = fs::File::open(&path).unwrap();
        let metadata = original.metadata().unwrap();
        assert_eq!(metadata.mode() & 0o777, 0o600);
        recovery.started("first");
        recovery.sync(now + STABLE).unwrap();
        assert_eq!(fs::metadata(&path).unwrap().ino(), metadata.ino());

        let now = now + STABLE;
        recovery.stopped("first");
        recovery.exited("second", now);
        recovery.sync(now).unwrap();
        assert_eq!(read(), ["second"]);
        recovery.sync(now + Duration::from_millis(4999)).unwrap();
        assert_eq!(read(), ["second"]);
        // A new run cancels the expiry of its predecessor.
        recovery.started("second");
        recovery.sync(now + EXIT_GRACE).unwrap();
        assert_eq!(read(), ["second"]);
        recovery.exited("second", now + EXIT_GRACE);
        recovery.sync(now + 2 * EXIT_GRACE).unwrap();
        assert!(read().is_empty());
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn shutdown_keeps_recent_exits_even_after_a_slow_stop() {
        let path = state_path();
        let recovery = Recovery::new(path.clone());
        let now = Instant::now();
        recovery.enable(now);
        recovery.started("old");
        recovery.exited("old", now);
        recovery.started("recent");
        recovery.exited("recent", now + Duration::from_secs(1));
        recovery.started("live");
        recovery.freeze(now + EXIT_GRACE);
        recovery.stopped("live");
        recovery.started("late");
        recovery.freeze(now + STABLE);
        recovery.sync(now + STABLE).unwrap();
        assert_eq!(
            AppRunningState::load(&path).unwrap().app_ids,
            ["live", "recent"]
        );
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn quick_clean_restarts_break_the_crash_streak() {
        let path = state_path();
        let store = AppStore::in_memory();
        fs::write(&path, r#"{"app_ids":["one"],"timestamp":1}"#).unwrap();
        // Three quick orderly stops, two crashes, a clean stop and three crashes.
        // A crash leaves the last monitor save without the shutdown barrier.
        for (clean, attempt) in [
            (true, 1),
            (true, 1),
            (true, 1),
            (false, 1),
            (false, 2),
            (true, 3),
            (false, 1),
            (false, 2),
            (false, 3),
        ] {
            let recovery = Recovery::new(path.clone());
            let now = Instant::now();
            assert_eq!(recovery.prepare(&store).unwrap(), ["one"]);
            recovery.started("one");
            recovery.enable(now);
            recovery.sync(now).unwrap();
            assert_eq!(AppRunningState::load(&path).unwrap().attempts, attempt);
            if clean {
                recovery.freeze(now);
                recovery.sync(now).unwrap();
                assert_eq!(AppRunningState::load(&path).unwrap().attempts, 0);
            }
        }
        assert!(Recovery::new(path.clone())
            .prepare(&store)
            .unwrap()
            .is_empty());
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn early_shutdown_keeps_the_full_list_and_resets_attempts() {
        let path = state_path();
        let store = AppStore::in_memory();
        for prepared in [false, true] {
            fs::write(
                &path,
                r#"{"app_ids":["one","two"],"timestamp":1,"attempts":2}"#,
            )
            .unwrap();
            let recovery = Recovery::new(path.clone());
            if prepared {
                recovery.prepare(&store).unwrap();
                recovery.started("one");
            }
            let now = Instant::now();
            recovery.freeze(now);
            // Startup finishing after the signal cannot enable a partial save.
            recovery.enable(now);
            recovery.sync(now).unwrap();
            let saved = AppRunningState::load(&path).unwrap();
            assert_eq!(saved.app_ids, ["one", "two"]);
            assert_eq!(saved.attempts, 0);
        }
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn interrupted_restores_preserve_the_old_list_until_the_attempt_limit() {
        let path = state_path();
        let store = AppStore::in_memory();
        use crate::apps::app::{AppType, ManagedApp};
        for id in ["two", "one"] {
            let mut app = ManagedApp::for_test(id, AppType::DesktopApp);
            app.name = id.into();
            store.add(&app).unwrap();
        }
        fs::write(&path, r#"{"app_ids":["one","two"],"timestamp":1}"#).unwrap();
        assert_eq!(AppRunningState::load(&path).unwrap().attempts, 0);
        for attempt in 1..=3 {
            let recovery = Recovery::new(path.clone());
            assert_eq!(recovery.prepare(&store).unwrap(), ["two", "one"]);
            recovery.started("two");
            recovery.sync(Instant::now()).unwrap();
            let saved = AppRunningState::load(&path).unwrap();
            assert_eq!(saved.attempts, attempt);
            assert_eq!(saved.app_ids, ["one", "two"]);
        }
        let fresh = Recovery::new(path.clone());
        assert!(fresh.prepare(&store).unwrap().is_empty());
        let saved = AppRunningState::load(&path).unwrap();
        assert!(saved.app_ids.is_empty());
        assert_eq!(saved.attempts, 0);
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn clock_changes_do_not_expire_apps_or_reset_attempts_early() {
        let path = state_path();
        let store = AppStore::in_memory();
        fs::write(
            &path,
            r#"{"app_ids":["one"],"timestamp":18446744073709551615,"attempts":1}"#,
        )
        .unwrap();
        let recovery = Recovery::new(path.clone());
        assert_eq!(recovery.prepare(&store).unwrap(), ["one"]);
        let restored = Instant::now();
        recovery.started("one");
        recovery.enable(restored);
        recovery.started("two");
        recovery.sync(restored + Duration::from_secs(59)).unwrap();
        assert_eq!(AppRunningState::load(&path).unwrap().attempts, 2);
        recovery.sync(restored + Duration::from_secs(60)).unwrap();
        let saved = AppRunningState::load(&path).unwrap();
        assert_eq!(saved.attempts, 0);
        assert_eq!(saved.app_ids, ["one", "two"]);
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn missing_empty_and_corrupt_state_do_not_block_future_saves() {
        let path = state_path();
        let store = AppStore::in_memory();
        assert!(Recovery::new(path.clone())
            .prepare(&store)
            .unwrap()
            .is_empty());
        for invalid in ["", "{", r#"{"app_ids":{},"timestamp":1}"#] {
            fs::write(&path, invalid).unwrap();
            let recovery = Recovery::new(path.clone());
            assert!(recovery.prepare(&store).is_err());
            recovery.enable(Instant::now());
            recovery.started("new");
            recovery.sync(Instant::now()).unwrap();
            assert_eq!(AppRunningState::load(&path).unwrap().app_ids, ["new"]);
        }
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn failed_atomic_write_leaves_the_old_file_intact() {
        // The target fits NAME_MAX but its sibling with the random temp
        // extension does not. This also fails when the test runs as root.
        let path = state_path().with_file_name(format!("{}.json", "a".repeat(240)));
        let old = br#"{"app_ids":["old"],"timestamp":1}"#;
        fs::write(&path, old).unwrap();
        assert!(AppRunningState::default().save(&path).is_err());
        assert_eq!(fs::read(&path).unwrap(), old);
        assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }
}
