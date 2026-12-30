use super::app::{AppStatus, ManagedApp};
use super::error::ApiError;
use super::launch::{self, LogCursor};
use super::native;
use super::state_recovery::Recovery;
use crate::remote::store::RemoteStore;
use log::{info, warn};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::process::Child;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// A run shorter than this counts as a failed start for restart backoff.
const STABLE_RUN: Duration = Duration::from_secs(30);
/// Consecutive failed starts after which the watchdog gives up.
const MAX_FAILURES: u32 = 5;

struct RunningApp {
    child: Child,
    pid: u32,
    started: Instant,
    /// Absent on the main desktop, unique for each private runtime.
    generation: Option<String>,
    log: LogCursor,
    window_ready: bool,
    _chrome: Option<super::chrome::Lease>,
}

impl RunningApp {
    fn outcome(&self, root: &std::path::Path, supervisor_ok: bool) -> (bool, Option<ApiError>) {
        if let Some((status, seen)) = self
            .generation
            .as_deref()
            .and_then(|generation| crate::remote::worker::application_exit(root, generation))
        {
            return (status.success(), self.log.exited(status, seen));
        }
        // A legacy runtime or a failure before the application was spawned.
        (
            supervisor_ok,
            if supervisor_ok {
                None
            } else {
                self.log.failure()
            },
        )
    }
}

impl Drop for RunningApp {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Watchdog restart state for an application that exited unexpectedly.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Restart {
    failures: u32,
    /// `None` once the watchdog has given up.
    due: Option<Instant>,
}

/// Delay before the next restart after `failures` consecutive failed starts.
fn backoff(failures: u32) -> Duration {
    Duration::from_secs(3u64.saturating_mul(1 << failures.min(7)).min(300))
}

/// Computes the next restart after an exit at `now` following a run of `ran`.
fn next_restart(previous: Option<Restart>, ran: Duration, now: Instant) -> Restart {
    let failures = if ran < STABLE_RUN {
        previous.map_or(0, |r| r.failures) + 1
    } else {
        0
    };
    Restart {
        failures,
        due: (failures < MAX_FAILURES).then(|| now + backoff(failures)),
    }
}

/// Ends the process group led by `pid`: SIGTERM, then SIGKILL unless `exited`
/// reports the leader gone within five seconds. The leader is the application's
/// reaper or runtime supervisor, which stays until the application has exited.
fn terminate_group(pid: u32, app_id: &str, mut exited: impl FnMut() -> std::io::Result<bool>) {
    let pgid = -(pid as i32);
    info!(
        "Stopping managed app process group (pid={}, pgid={})",
        pid, pgid
    );

    if unsafe { libc::kill(pgid, libc::SIGTERM) } != 0 {
        let err = std::io::Error::last_os_error();
        if err.raw_os_error() != Some(libc::ESRCH) {
            warn!(
                "Failed to send SIGTERM to process group {} for app {}: {}",
                pgid, app_id, err
            );
        }
    }

    for _ in 0..50 {
        match exited() {
            Ok(true) => return,
            Ok(false) => std::thread::sleep(Duration::from_millis(100)),
            Err(e) => {
                warn!("Failed to poll app {} during shutdown: {}", app_id, e);
                break;
            }
        }
    }

    warn!(
        "Process group {} for app {} did not exit after SIGTERM, sending SIGKILL",
        pgid, app_id
    );
    if unsafe { libc::kill(pgid, libc::SIGKILL) } != 0 {
        let err = std::io::Error::last_os_error();
        if err.raw_os_error() != Some(libc::ESRCH) {
            warn!(
                "Failed to send SIGKILL to process group {} for app {}: {}",
                pgid, app_id, err
            );
        }
    }
}

type AppLock = Arc<Mutex<()>>;

/// Keep validation, process replacement and the entire termination wait ordered
/// for one ID, without blocking the shutdown of unrelated process groups.
#[derive(Clone, Default)]
pub(super) struct Operations(Arc<Mutex<HashMap<String, AppLock>>>);

impl Operations {
    pub fn for_app(&self, id: &str) -> AppLock {
        let mut locks = self.0.lock().unwrap();
        locks.retain(|_, lock| Arc::strong_count(lock) > 1);
        locks.entry(id.to_owned()).or_default().clone()
    }
}

#[derive(Clone)]
pub struct ProcessManager {
    pub(crate) notifications: Arc<crate::web::notifications::Hub>,
    operations: Operations,
    recovery: Arc<Recovery>,
    processes: Arc<Mutex<HashMap<String, RunningApp>>>,
    restarts: Arc<Mutex<HashMap<String, Restart>>>,
    failures: Arc<Mutex<HashMap<String, ApiError>>>,
    /// App store reference for watchdog restarts
    store: Option<Arc<super::store::AppStore>>,
    /// Decides whether an app runs in its own runtime.
    remote: Arc<RemoteStore>,
    /// Where runtimes publish their state; see `worker::runtimes_dir`.
    runtimes: PathBuf,
}

impl ProcessManager {
    pub(super) fn new(
        remote: Arc<RemoteStore>,
        runtimes: PathBuf,
        recovery: Arc<Recovery>,
    ) -> Self {
        Self {
            notifications: Arc::default(),
            operations: Default::default(),
            recovery,
            processes: Arc::new(Mutex::new(HashMap::new())),
            restarts: Arc::new(Mutex::new(HashMap::new())),
            failures: Arc::new(Mutex::new(HashMap::new())),
            store: None,
            remote,
            runtimes,
        }
    }

    pub fn set_store(&mut self, store: Arc<super::store::AppStore>) {
        use tokio::signal::unix::{signal, SignalKind};
        self.store = Some(store.clone());
        let manager = self.clone();
        // Start the five-second grace at exit. Keep the regular tick for
        // retries and missed signals.
        let mut children = signal(SignalKind::child()).ok();
        tokio::spawn(async move {
            let mut retry = tokio::time::interval(Duration::from_secs(3));
            loop {
                tokio::select! {
                    _ = retry.tick() => {}
                    Some(_) = async { children.as_mut()?.recv().await } => {}
                }
                let manager = manager.clone();
                let store = store.clone();
                let _ = tokio::task::spawn_blocking(move || manager.watchdog_tick(&store)).await;
            }
        });
    }

    pub(super) fn watchdog_tick(&self, store: &super::store::AppStore) {
        if self.recovery.frozen() {
            return;
        }
        let now = Instant::now();
        let ids: Vec<_> = self.processes.lock().unwrap().keys().cloned().collect();
        for app_id in ids {
            let operation = self.operations.for_app(&app_id);
            let Ok(_guard) = operation.try_lock() else {
                continue;
            };
            let mut procs = self.processes.lock().unwrap();
            let Some(running) = procs.get_mut(&app_id) else {
                continue;
            };
            let status = match running.child.try_wait() {
                Ok(None) => continue,
                Ok(Some(status)) => Some(status),
                Err(_) => None,
            };
            let (clean, failure) = running.outcome(
                &self.runtime_dir(&app_id),
                status.is_some_and(|s| s.success()),
            );
            if self.recovery.frozen() {
                return;
            }
            // Publish the reason before removing the process. A list request
            // triggered by the disappearing tab must see one or the other.
            let permanent = failure.as_ref().is_some_and(launch::permanent);
            if let Some(error) = failure {
                self.failures.lock().unwrap().insert(app_id.clone(), error);
            }
            let running = procs.remove(&app_id).unwrap();
            drop(procs);
            if clean {
                self.restarts.lock().unwrap().remove(&app_id);
                self.recovery.exited(&app_id, now);
                continue;
            }
            let ran = running.started.elapsed();
            let mut restarts = self.restarts.lock().unwrap();
            let mut next = next_restart(restarts.get(&app_id).copied(), ran, now);
            if permanent {
                next.due = None;
            }
            if let Some(due) = next.due {
                info!(
                    "Watchdog: app {} exited unexpectedly; restarting in {}s",
                    app_id,
                    due.saturating_duration_since(now).as_secs()
                );
            } else {
                self.recovery.exited(&app_id, now);
                warn!(
                    "Watchdog: app {} failed to start {} times; giving up until it is started again",
                    app_id, next.failures
                );
            }
            restarts.insert(app_id, next);
        }
        let due: Vec<String> = self
            .restarts
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, r)| r.due.is_some_and(|d| d <= now))
            .map(|(id, _)| id.clone())
            .collect();
        for app_id in due {
            let operation = self.operations.for_app(&app_id);
            let _guard = operation.lock().unwrap();
            // A stop or manual start may have retired this retry while we waited.
            let retry = self
                .restarts
                .lock()
                .unwrap()
                .get(&app_id)
                .and_then(|r| r.due);
            if self.recovery.frozen() || retry.is_none_or(|due| due > now) {
                continue;
            }
            match store
                .get(&app_id)
                .and_then(|app| self.spawn(&app).map(|r| (app, r)))
            {
                Ok((app, running)) => {
                    info!(
                        "Watchdog: restarted app '{}' (pid={})",
                        app.name, running.pid
                    );
                    if let Some(r) = self.restarts.lock().unwrap().get_mut(&app_id) {
                        r.due = None;
                    }
                    self.processes.lock().unwrap().insert(app_id, running);
                }
                Err(_) if self.recovery.frozen() => return,
                Err(e) => {
                    warn!("Watchdog: failed to restart {}: {}", app_id, e);
                    let mut restarts = self.restarts.lock().unwrap();
                    let mut next =
                        next_restart(restarts.get(&app_id).copied(), Duration::ZERO, now);
                    if launch::permanent(&e) {
                        next.due = None;
                    }
                    if next.due.is_none() {
                        self.recovery.exited(&app_id, now);
                    }
                    self.failures.lock().unwrap().insert(app_id.clone(), e);
                    restarts.insert(app_id, next);
                }
            }
        }
    }

    fn spawn(&self, app: &ManagedApp) -> Result<RunningApp, ApiError> {
        let mut app = app.clone();
        let peers = self
            .store
            .as_ref()
            .map(|s| s.list())
            .transpose()?
            .unwrap_or_default();
        if app.webkit_url().is_some() {
            super::desktop::refresh_web_command(&mut app)?;
            if super::desktop::webkit_status() == "missing" {
                return Err(ApiError::new(
                    "webkitgtk_unavailable",
                    "Install WebKitGTK 4.1 (libwebkit2gtk-4.1-0) on the iVnc host",
                ));
            }
        }
        let chrome = super::chrome::acquire(&mut app, &peers)?;
        let generation = native::runs_in_worker(&app, &self.remote)?.then(crate::remote::token);
        let mut command = native::build_command(&app, generation.as_deref())?;
        let log = LogCursor::new(native::log_path(&app.id));
        if !self.recovery.started(&app.id) {
            return Err("iVnc is shutting down".into());
        }
        if generation.is_some() && crate::remote::notifications::enabled(&app) {
            // With no socket, the supervisor falls back to the original session.
            if let Ok(socket) = self.notifications.connect(&app.id) {
                command.stdin(std::os::fd::OwnedFd::from(socket));
            }
        }
        let child = command
            .spawn()
            .map_err(|e| format!("Failed to start: {}", e))?;
        self.failures.lock().unwrap().remove(&app.id);
        Ok(RunningApp {
            pid: child.id(),
            child,
            started: Instant::now(),
            generation,
            log,
            window_ready: false,
            _chrome: chrome,
        })
    }

    pub fn start(&self, app: &ManagedApp) -> Result<u32, ApiError> {
        let operation = self.operations.for_app(&app.id);
        let _guard = operation.lock().unwrap();
        if self.recovery.frozen() {
            return Err("iVnc is shutting down".into());
        }
        if self.is_running(&app.id) {
            return Err(ApiError::new(
                "app_already_running",
                "App is already running",
            ));
        }

        // The watchdog may not have collected an exited reaper yet. Retire that
        // generation before validating a new attempt, including failed preflight.
        self.processes.lock().unwrap().remove(&app.id);

        self.restarts.lock().unwrap().remove(&app.id);
        self.failures.lock().unwrap().remove(&app.id);

        let running = self.spawn(app).inspect_err(|e| {
            self.recovery.stopped(&app.id);
            if self.recovery.frozen() {
                return;
            }
            self.failures
                .lock()
                .unwrap()
                .insert(app.id.clone(), e.clone());
        })?;
        let pid = running.pid;
        info!("Started managed app '{}' (pid={})", app.name, pid);
        self.processes
            .lock()
            .unwrap()
            .insert(app.id.clone(), running);
        Ok(pid)
    }

    pub fn stop(&self, app_id: &str) -> Result<(), ApiError> {
        self.stop_if(app_id, || Ok(()))
    }

    pub(super) fn stop_if(
        &self,
        app_id: &str,
        validate: impl FnOnce() -> Result<(), ApiError>,
    ) -> Result<(), ApiError> {
        let operation = self.operations.for_app(app_id);
        let _guard = operation.lock().unwrap();
        // The watchdog must not replace the process between validation and stop.
        validate()?;
        self.recovery.stopped(app_id);
        let pending = self.restarts.lock().unwrap().remove(app_id).is_some();
        let failed = self.failures.lock().unwrap().remove(app_id).is_some();

        let mut procs = self.processes.lock().unwrap();
        if let Some(mut running) = procs.remove(app_id) {
            drop(procs);
            terminate_group(running.pid, app_id, || {
                running.child.try_wait().map(|s| s.is_some())
            });
            let _ = running.child.wait();
            Ok(())
        } else if pending || failed {
            Ok(())
        } else {
            Err(ApiError::new("app_not_running", "App is not running"))
        }
    }

    pub fn while_stopped<T>(
        &self,
        id: &str,
        operation: impl FnOnce() -> Result<T, ApiError>,
    ) -> Result<T, ApiError> {
        let lock = self.operations.for_app(id);
        let _guard = lock.lock().unwrap();
        if self.is_running(id) {
            return Err(ApiError::new(
                "chrome_profile_busy",
                "Application is running; retry after stopping it",
            ));
        }
        self.processes.lock().unwrap().remove(id);
        operation()
    }

    pub fn status(&self, app_id: &str) -> AppStatus {
        // The endpoint is read without holding the process table.
        let running = self
            .processes
            .lock()
            .unwrap()
            .get_mut(app_id)
            .map(|r| (r.child.try_wait(), r.generation.is_some(), r.pid));
        if let Some((result, worker, pid)) = running {
            match (result, worker) {
                (Ok(Some(status)), _) if status.success() => AppStatus::Stopped,
                (Ok(Some(_)) | Err(_), _) => AppStatus::Crashed,
                // The supervisor publishes its endpoint once the runtime is ready.
                (Ok(None), true)
                    if !crate::remote::worker::endpoint_in(&self.runtimes, app_id)
                        .is_ok_and(|e| e.supervisor == pid) =>
                {
                    AppStatus::Starting
                }
                (Ok(None), _) => AppStatus::Running,
            }
        } else if self.restarts.lock().unwrap().contains_key(app_id)
            || self.failures.lock().unwrap().contains_key(app_id)
        {
            // Waiting for a backoff restart, or given up after repeated failures.
            AppStatus::Crashed
        } else {
            AppStatus::Stopped
        }
    }

    pub fn pid(&self, app_id: &str) -> Option<u32> {
        let procs = self.processes.lock().unwrap();
        procs.get(app_id).map(|r| r.pid)
    }

    /// Use the same endpoint we validated against the live supervisor. A
    /// previous runtime's endpoint file may still exist during a restart.
    pub(crate) fn worker_endpoint(&self, id: &str) -> Option<crate::remote::worker::Endpoint> {
        let endpoint = crate::remote::worker::endpoint_in(&self.runtimes, id).ok()?;
        let mut processes = self.processes.lock().unwrap();
        let running = processes.get_mut(id)?;
        (running.generation.is_some()
            && running.pid == endpoint.supervisor
            && !endpoint.generation.is_empty()
            && matches!(running.child.try_wait(), Ok(None)))
        .then_some(endpoint)
    }

    pub(crate) fn worker_generation(&self, id: &str, launched: Option<u32>) -> Option<String> {
        self.worker_endpoint(id)
            .filter(|e| launched.is_none_or(|pid| pid == e.supervisor))
            .map(|e| e.generation)
    }

    pub fn failure(&self, app_id: &str) -> Option<ApiError> {
        let mut procs = self.processes.lock().unwrap();
        let Some(running) = procs.get_mut(app_id) else {
            return self.failures.lock().unwrap().get(app_id).cloned();
        };
        if self.recovery.frozen() {
            return None;
        }
        match running.child.try_wait() {
            Ok(None) => launch::stopped_failure(running.pid),
            Ok(Some(status)) => {
                running
                    .outcome(&self.runtime_dir(app_id), status.success())
                    .1
            }
            Err(_) => None,
        }
    }

    pub fn record_failure(&self, app_id: &str, error: ApiError) {
        let lock = self.operations.for_app(app_id);
        let _guard = lock.lock().unwrap();
        // An older HTTP startup request must not mark a newer live attempt failed.
        if self.recovery.frozen() || self.is_running(app_id) {
            return;
        }
        // As before, a failed synchronous /start retires its retry. Keep the
        // diagnosis visible throughout that transition, including to other tabs.
        self.recovery.stopped(app_id);
        self.restarts.lock().unwrap().remove(app_id);
        self.failures
            .lock()
            .unwrap()
            .insert(app_id.to_owned(), error);
        self.processes.lock().unwrap().remove(app_id);
    }

    pub fn window_ready(&self, app_id: &str) -> Option<bool> {
        let generation = {
            let mut processes = self.processes.lock().unwrap();
            let running = processes.get_mut(app_id)?;
            if !matches!(running.child.try_wait(), Ok(None)) {
                return None;
            }
            let Some(generation) = &running.generation else {
                return Some(running.window_ready);
            };
            generation.clone()
        };
        crate::remote::worker::window_ready(&self.runtime_dir(app_id), &generation)
    }

    /// Resolve Wayland peer credentials against live managed process trees.
    /// Called by the blocking monitor, never from the rendering loop. Process
    /// groups also identify children adopted by the application's reaper.
    pub fn apps_for_clients(&self, pids: &HashSet<i32>) -> BTreeMap<i32, String> {
        let roots: HashMap<i32, String> = self
            .processes
            .lock()
            .unwrap()
            .iter_mut()
            .filter_map(|(id, r)| {
                (r.generation.is_none() && matches!(r.child.try_wait(), Ok(None)))
                    .then(|| (r.pid as i32, id.clone()))
            })
            .collect();
        let resolved: BTreeMap<i32, String> = pids
            .iter()
            .filter_map(|&peer| {
                let group = unsafe { libc::getpgid(peer) };
                let mut pid = peer;
                if let Some(id) = roots.get(&group) {
                    return Some((peer, id.clone()));
                }
                for _ in 0..64 {
                    if let Some(id) = roots.get(&pid) {
                        return Some((peer, id.clone()));
                    }
                    if pid <= 1 {
                        break;
                    }
                    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
                    // comm may contain spaces or parentheses. Fields after its last
                    // closing parenthesis start with state, then PPID.
                    pid = stat
                        .rsplit_once(')')?
                        .1
                        .split_whitespace()
                        .nth(1)?
                        .parse()
                        .ok()?;
                }
                None
            })
            .collect();
        let visible: HashSet<&String> = resolved.values().collect();
        for (id, running) in self.processes.lock().unwrap().iter_mut() {
            // The process may have restarted while /proc was being inspected.
            // A snapshot of its previous generation cannot make it ready.
            if roots.get(&(running.pid as i32)) == Some(id) {
                if !running.window_ready && visible.contains(id) {
                    super::compat::mark_window_seen(id);
                }
                running.window_ready = visible.contains(id);
            }
        }
        resolved
    }

    pub fn runtime_dir(&self, app_id: &str) -> PathBuf {
        self.runtimes.join(app_id)
    }

    /// Whether a live process of the app runs in its own runtime.
    pub fn worker_ids(&self) -> Vec<String> {
        self.processes
            .lock()
            .unwrap()
            .iter_mut()
            .filter_map(|(id, running)| {
                (running.generation.is_some() && matches!(running.child.try_wait(), Ok(None)))
                    .then(|| id.clone())
            })
            .collect()
    }

    /// Record a live process without launching it, for runtime-transition tests.
    #[cfg(test)]
    pub(crate) fn testing_insert(&self, app_id: &str, worker: bool) {
        let mut command = std::process::Command::new("sleep");
        command.arg("30");
        native::configure_app_session(&mut command);
        self.testing_insert_child(app_id, worker, command.spawn().expect("sleep"));
    }

    #[cfg(test)]
    pub(super) fn testing_insert_child(&self, app_id: &str, worker: bool, child: Child) {
        self.recovery.started(app_id);
        self.processes.lock().unwrap().insert(
            app_id.to_string(),
            RunningApp {
                pid: child.id(),
                child,
                started: Instant::now(),
                generation: worker.then(|| "current".to_owned()),
                log: LogCursor::new(self.runtime_dir(app_id).join("app.log")),
                window_ready: false,
                _chrome: None,
            },
        );
    }

    /// Whether a live process of the app runs in its own runtime.
    pub fn in_worker(&self, app_id: &str) -> Option<bool> {
        let mut procs = self.processes.lock().unwrap();
        let running = procs.get_mut(app_id)?;
        matches!(running.child.try_wait(), Ok(None)).then_some(running.generation.is_some())
    }

    fn is_running(&self, app_id: &str) -> bool {
        matches!(
            self.status(app_id),
            AppStatus::Running | AppStatus::Starting
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::apps::{api::AppsState, app::AppType};

    #[test]
    fn clean_exit_expires_but_a_pending_watchdog_retry_survives() {
        let state = AppsState::for_test(None, None);
        let manager = &state.process;
        for (id, program) in [("done", "true"), ("retry", "false")] {
            let mut child = std::process::Command::new(program).spawn().unwrap();
            child.wait().unwrap();
            manager.testing_insert_child(id, false, child);
        }
        manager.watchdog_tick(&state.store);
        let now = Instant::now();
        assert_eq!(manager.status("done"), AppStatus::Stopped);
        assert_eq!(manager.status("retry"), AppStatus::Crashed);
        assert_eq!(manager.recovery.ids(now), ["done", "retry"]);
        assert_eq!(
            manager.recovery.ids(now + Duration::from_secs(5)),
            ["retry"]
        );
        manager.stop("retry").unwrap();
        assert!(manager.recovery.ids(now).is_empty());
    }

    #[tokio::test]
    async fn closing_a_desktop_during_restore_or_shutdown_does_not_relaunch_it() {
        let state = AppsState::for_test(None, None);
        let manager = &state.process;
        let root = manager.runtimes.parent().unwrap();
        std::fs::create_dir_all(root).unwrap();
        let path = root.join("app_running_state.json");
        std::fs::write(&path, r#"{"app_ids":["closed.app"],"timestamp":1}"#).unwrap();
        manager.recovery.prepare(&state.store).unwrap();
        // A dot in the ID ensures any accidental launch fails before spawning a runtime.
        let mut app = ManagedApp::for_test("closed.app", AppType::DesktopApp);
        app.autostart = true;
        state.store.add(&app).unwrap();
        let mut child = std::process::Command::new("true").spawn().unwrap();
        child.wait().unwrap();
        manager.testing_insert_child(&app.id, true, child);
        manager.watchdog_tick(&state.store);
        let now = Instant::now();
        assert!(manager
            .recovery
            .ids(now + Duration::from_secs(5))
            .is_empty());
        state.start_autostart_apps().await.unwrap();
        assert_eq!(manager.status(&app.id), AppStatus::Stopped);

        // An explicit close racing shutdown must not change the frozen list
        // or make the shutdown wait for an already reaped process.
        manager.recovery.enable(now);
        manager.testing_insert(&app.id, true);
        state.begin_shutdown();
        manager.stop(&app.id).unwrap();
        manager.watchdog_tick(&state.store);
        tokio::time::timeout(
            Duration::from_secs(2),
            state.shutdown_running_apps_with_state(),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(manager.status(&app.id), AppStatus::Stopped);
        let saved: serde_json::Value =
            serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        assert_eq!(saved["app_ids"], serde_json::json!([app.id]));
        assert_eq!(saved["attempts"], 0);
        std::fs::remove_dir_all(root).unwrap();
    }

    fn stubborn(manager: &ProcessManager, id: &str) {
        use std::io::Read;
        let mut cmd = std::process::Command::new("sh");
        cmd.args(["-c", "trap '' TERM; echo ready; exec sleep 30"])
            .stdout(std::process::Stdio::piped());
        native::configure_app_session(&mut cmd);
        let mut child = cmd.spawn().unwrap();
        let mut ready = [0; 6];
        child.stdout.take().unwrap().read_exact(&mut ready).unwrap();
        assert_eq!(&ready, b"ready\n");
        manager.testing_insert_child(id, true, child);
    }

    #[tokio::test]
    async fn shutdown_stops_stubborn_groups_in_parallel_and_same_id_start_waits() {
        let state = AppsState::for_test(None, None);
        let manager = &state.process;
        let root = manager.runtimes.parent().unwrap();
        std::fs::create_dir_all(root).unwrap();
        state.initialize_running_apps().await;
        stubborn(manager, "single");
        let started = Instant::now();
        let stop = {
            let manager = manager.clone();
            tokio::task::spawn_blocking(move || manager.stop("single"))
        };
        while manager.pid("single").is_some() {
            tokio::task::yield_now().await;
        }
        // Already removed from the recovery list, still waiting for SIGKILL.
        assert!(manager.recovery.ids(Instant::now()).is_empty());
        // An invalid preflight exercises the actual start path without launching
        // a runtime. It cannot run until the previous generation is reaped.
        let invalid = ManagedApp::for_test("single", AppType::BackgroundApp);
        let start = {
            let manager = manager.clone();
            tokio::task::spawn_blocking(move || manager.start(&invalid))
        };
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(!start.is_finished());
        stop.await.unwrap().unwrap();
        let single = started.elapsed();
        assert!(single >= Duration::from_secs(5));
        assert!(start.await.unwrap().is_err());

        for id in ["first", "second", "third"] {
            let mut app = ManagedApp::for_test(id, AppType::DesktopApp);
            app.name = id.to_owned();
            state.store.add(&app).unwrap();
            stubborn(manager, id);
            assert_eq!(manager.status(id), AppStatus::Starting);
        }
        let started = Instant::now();
        state.shutdown_running_apps_with_state().await.unwrap();
        let all = started.elapsed();
        assert!(
            all >= Duration::from_secs(5) && all < 2 * single,
            "{all:?} vs {single:?}"
        );
        assert!(manager.processes.lock().unwrap().is_empty());
        assert_eq!(
            manager.recovery.ids(Instant::now()),
            ["first", "second", "third"]
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn suspended_supervisor_is_reported_without_restarting_and_clears_on_resume() {
        let manager = ProcessManager::new(
            Arc::new(RemoteStore::in_memory()),
            PathBuf::new(),
            Arc::new(Recovery::new(PathBuf::new())),
        );
        let mut command = std::process::Command::new("sleep");
        command.arg("30");
        native::configure_app_session(&mut command);
        let child = command.spawn().unwrap();
        let pid = child.id();
        manager.processes.lock().unwrap().insert(
            "paused".into(),
            RunningApp {
                child,
                pid,
                started: Instant::now(),
                generation: None,
                log: LogCursor::new(PathBuf::new()),
                window_ready: false,
                _chrome: None,
            },
        );
        struct Cleanup(ProcessManager, u32);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                unsafe { libc::kill(-(self.1 as i32), libc::SIGCONT) };
                let _ = self.0.stop("paused");
            }
        }
        let _cleanup = Cleanup(manager.clone(), pid);
        assert!(manager.failure("paused").is_none());
        assert_eq!(unsafe { libc::kill(-(pid as i32), libc::SIGSTOP) }, 0);
        let until = Instant::now() + Duration::from_secs(2);
        while manager.failure("paused").is_none() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            manager.failure("paused").unwrap().code,
            "app_process_stopped"
        );
        manager.watchdog_tick(&super::super::store::AppStore::in_memory());
        assert_eq!(manager.pid("paused"), Some(pid));
        assert_eq!(manager.status("paused"), AppStatus::Running);
        assert!(manager.restarts.lock().unwrap().is_empty());

        assert_eq!(unsafe { libc::kill(-(pid as i32), libc::SIGCONT) }, 0);
        let until = Instant::now() + Duration::from_secs(2);
        while manager.failure("paused").is_some() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(manager.failure("paused").is_none());
    }

    #[test]
    fn failed_preflight_cannot_be_overwritten_by_an_uncollected_old_exit() {
        let manager = ProcessManager::new(
            Arc::new(RemoteStore::in_memory()),
            PathBuf::new(),
            Arc::new(Recovery::new(PathBuf::new())),
        );
        let app = ManagedApp::for_test("stale-start", super::super::app::AppType::BackgroundApp);
        let mut child = std::process::Command::new("true").spawn().unwrap();
        child.wait().unwrap();
        manager.processes.lock().unwrap().insert(
            app.id.clone(),
            RunningApp {
                pid: child.id(),
                child,
                started: Instant::now(),
                generation: None,
                log: LogCursor::new(PathBuf::new()),
                window_ready: true,
                _chrome: None,
            },
        );
        let error = manager.start(&app).unwrap_err();
        assert!(!manager.processes.lock().unwrap().contains_key(&app.id));
        manager.watchdog_tick(&super::super::store::AppStore::in_memory());
        assert!(manager.restarts.lock().unwrap().is_empty());
        assert_eq!(manager.failure(&app.id).unwrap().message, error.message);
        manager.stop(&app.id).unwrap();
        assert_eq!(manager.status(&app.id), AppStatus::Stopped);
    }

    #[test]
    fn quick_exits_back_off_and_give_up_while_stable_runs_reset() {
        let now = Instant::now();
        let mut restart = None;
        let mut delays = Vec::new();
        for _ in 0..MAX_FAILURES {
            let next = next_restart(restart, Duration::from_secs(1), now);
            if let Some(due) = next.due {
                delays.push(due - now);
            }
            restart = Some(next);
        }
        assert_eq!(delays, [6, 12, 24, 48].map(Duration::from_secs).to_vec());
        assert_eq!(restart.unwrap().due, None);
        let stable = next_restart(restart, STABLE_RUN, now);
        assert_eq!(stable.failures, 0);
        assert_eq!(stable.due, Some(now + Duration::from_secs(3)));
        assert_eq!(backoff(30), Duration::from_secs(300));
    }

    #[test]
    fn stopping_ends_application_processes_that_ignore_sigterm() {
        let dir = std::env::temp_dir().join(format!("ivnc-reaper-{}", crate::remote::token()));
        std::fs::create_dir_all(&dir).unwrap();
        // One process stays in the application's process group, one leaves it.
        let script = format!(
            "trap '' TERM; setsid sh -c 'echo $$ > {0}/outside; exec sleep 60' & echo $$ > {0}/inside; exec sleep 60",
            dir.display()
        );
        // The reaper must be the only thread of its process, as in `main`.
        let reaper = unsafe { libc::fork() };
        if reaper == 0 {
            let code = std::panic::catch_unwind(|| {
                unsafe { libc::setpgid(0, 0) };
                crate::remote::worker::reap(vec!["sh".into(), "-c".into(), script.into()])
            });
            unsafe { libc::_exit(code.unwrap_or(101)) };
        }
        let pid = |name: &str| -> i32 {
            for _ in 0..100 {
                if let Some(pid) = std::fs::read_to_string(dir.join(name))
                    .ok()
                    .and_then(|s| s.trim().parse().ok())
                {
                    return pid;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            panic!("{name} did not start");
        };
        let (inside, outside) = (pid("inside"), pid("outside"));
        // Wait until both run `sleep`, which then ignores SIGTERM.
        std::thread::sleep(Duration::from_millis(300));
        let alive = |pid: i32| {
            std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
                !matches!(
                    stat.rsplit_once(')')
                        .and_then(|(_, rest)| rest.trim_start().chars().next()),
                    Some('Z' | 'X')
                )
            })
        };
        assert!(alive(inside) && alive(outside));

        let started = Instant::now();
        terminate_group(reaper as u32, "app", || {
            match unsafe { libc::waitpid(reaper, std::ptr::null_mut(), libc::WNOHANG) } {
                0 => Ok(false),
                -1 => Err(std::io::Error::last_os_error()),
                _ => Ok(true),
            }
        });
        let _ = unsafe { libc::waitpid(reaper, std::ptr::null_mut(), 0) };
        // The reaper outlived SIGTERM, so the group was killed after the grace period.
        assert!(started.elapsed() >= Duration::from_secs(4));
        std::thread::sleep(Duration::from_millis(200));
        assert!(!alive(inside));
        assert!(!alive(outside));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn shared_apps_start_until_their_runtime_is_ready() {
        let runtimes =
            std::env::temp_dir().join(format!("ivnc-runtimes-{}", crate::remote::token()));
        let manager = ProcessManager::new(
            Arc::new(RemoteStore::in_memory()),
            runtimes.clone(),
            Arc::new(Recovery::new(PathBuf::new())),
        );
        let run = |id: &str, worker: bool| {
            let child = std::process::Command::new("sleep")
                .arg("30")
                .spawn()
                .unwrap();
            let running = RunningApp {
                pid: child.id(),
                child,
                started: Instant::now(),
                generation: worker.then(|| "current".to_owned()),
                log: LogCursor::new(runtimes.join(id).join("app.log")),
                window_ready: false,
                _chrome: None,
            };
            let pid = running.pid;
            manager.processes.lock().unwrap().insert(id.into(), running);
            pid
        };
        let local = format!("test-{}", crate::remote::token());
        let local_pid = run(&local, false);
        assert_eq!(manager.status(&local), AppStatus::Running);
        assert_eq!(manager.window_ready(&local), Some(false));
        manager.apps_for_clients(&HashSet::from([local_pid as i32]));
        assert_eq!(manager.window_ready(&local), Some(true));
        manager.apps_for_clients(&HashSet::new());
        assert_eq!(manager.window_ready(&local), Some(false));
        assert_eq!(manager.in_worker(&local), Some(false));

        let shared = format!("test-{}", crate::remote::token());
        let pid = run(&shared, true);
        assert_eq!(manager.status(&shared), AppStatus::Starting);
        assert!(manager.is_running(&shared));
        assert_eq!(manager.in_worker(&shared), Some(true));
        let root = manager.runtime_dir(&shared);
        std::fs::create_dir_all(&root).unwrap();
        let publish = |supervisor| {
            let endpoint = crate::remote::worker::Endpoint {
                port: 1,
                password: String::new(),
                generation: "current".into(),
                supervisor,
            };
            std::fs::write(
                root.join("endpoint.json"),
                serde_json::to_vec(&endpoint).unwrap(),
            )
            .unwrap();
        };
        // An endpoint left by another supervisor does not count.
        publish(std::process::id());
        assert_eq!(manager.status(&shared), AppStatus::Starting);
        assert_eq!(manager.worker_generation(&shared, None), None);
        publish(pid);
        assert_eq!(manager.status(&shared), AppStatus::Running);
        assert_eq!(manager.worker_generation(&shared, Some(local_pid)), None);
        assert_eq!(
            manager.worker_generation(&shared, Some(pid)).as_deref(),
            Some("current")
        );
        let refused = manager.stop_if(&shared, || {
            assert!(manager.operations.for_app(&shared).try_lock().is_err());
            Err("generation changed".into())
        });
        assert!(refused.is_err());
        assert_eq!(manager.status(&shared), AppStatus::Running);

        for id in [local, shared] {
            let mut running = manager.processes.lock().unwrap().remove(&id).unwrap();
            let _ = running.child.kill();
            let _ = running.child.wait();
            assert_eq!(manager.in_worker(&id), None);
        }
        std::fs::remove_dir_all(runtimes).unwrap();
    }
}
