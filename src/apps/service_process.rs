use super::app::{AppStatus, ManagedApp};
use super::process::Operations;
use super::state_recovery::Recovery;
use log::{info, warn};
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

struct RunningService {
    child: Child,
    pid: u32,
}

#[derive(Clone)]
pub struct ServiceProcessManager {
    processes: Arc<Mutex<HashMap<String, RunningService>>>,
    operations: Operations,
    recovery: Arc<Recovery>,
}

impl ServiceProcessManager {
    pub(super) fn new(recovery: Arc<Recovery>) -> Self {
        Self {
            processes: Default::default(),
            operations: Default::default(),
            recovery,
        }
    }

    pub fn set_store(&self, store: Arc<super::store::AppStore>) {
        let manager = self.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(3)).await;
                let manager = manager.clone();
                let store = store.clone();
                let _ = tokio::task::spawn_blocking(move || manager.watchdog_tick(&store)).await;
            }
        });
    }

    fn watchdog_tick(&self, store: &super::store::AppStore) {
        let ids: Vec<_> = self.processes.lock().unwrap().keys().cloned().collect();
        for id in ids {
            let operation = self.operations.for_app(&id);
            let Ok(_guard) = operation.try_lock() else {
                continue;
            };
            if self.recovery.frozen() {
                return;
            }
            let mut procs = self.processes.lock().unwrap();
            let Some(running) = procs.get_mut(&id) else {
                continue;
            };
            if matches!(running.child.try_wait(), Ok(None)) {
                continue;
            }
            procs.remove(&id);
            drop(procs);
            if let Err(e) = store
                .get(&id)
                .and_then(|app| self.spawn(&app).map_err(Into::into))
            {
                warn!("Watchdog: failed to restart service for app {id}: {e}");
                self.recovery.stopped(&id);
            }
        }
    }

    fn spawn(&self, app: &ManagedApp) -> Result<u32, String> {
        let mut cmd = build_service_command(app)?;
        if !self.recovery.started(&app.id) {
            return Err("iVnc is shutting down".into());
        }
        let child = cmd
            .spawn()
            .map_err(|e| format!("Failed to start service: {}", e))?;
        let pid = child.id();
        info!("Started service for app '{}' (pid={})", app.name, pid);
        self.processes
            .lock()
            .unwrap()
            .insert(app.id.clone(), RunningService { child, pid });
        Ok(pid)
    }

    pub async fn start_and_wait(&self, app: &ManagedApp) -> Result<Option<u32>, String> {
        if !has_launch_command(app) {
            return Ok(None);
        }
        let manager = self.clone();
        let launch = app.clone();
        let (pid, started) = tokio::task::spawn_blocking(move || {
            let operation = manager.operations.for_app(&launch.id);
            let _guard = operation.lock().unwrap();
            if manager.recovery.frozen() {
                return Err("iVnc is shutting down".to_string());
            }
            if manager.is_running(&launch.id) {
                return Ok((manager.pid(&launch.id), false));
            }
            manager
                .spawn(&launch)
                .inspect_err(|_| manager.recovery.stopped(&launch.id))
                .map(|pid| (Some(pid), true))
        })
        .await
        .map_err(|e| e.to_string())??;

        if started {
            if let Err(err) = self.wait_until_ready(app).await {
                let _ = self.stop(&app.id).await;
                return Err(err);
            }
        }
        Ok(pid)
    }

    pub async fn stop(&self, app_id: &str) -> Result<(), String> {
        let manager = self.clone();
        let id = app_id.to_owned();
        tokio::task::spawn_blocking(move || {
            let operation = manager.operations.for_app(&id);
            let _guard = operation.lock().unwrap();
            manager.recovery.stopped(&id);
            let running = manager.processes.lock().unwrap().remove(&id);
            if let Some(mut running) = running {
                terminate_process_group(&id, &mut running);
                let _ = running.child.wait();
            }
        })
        .await
        .map_err(|e| e.to_string())
    }

    pub fn status(&self, app_id: &str) -> AppStatus {
        // Only the watchdog consumes exits, so reading status cannot cancel a retry.
        let mut procs = self.processes.lock().unwrap();
        match procs.get_mut(app_id) {
            Some(running) => match running.child.try_wait() {
                Ok(None) => AppStatus::Running,
                _ => AppStatus::Crashed,
            },
            None => AppStatus::Stopped,
        }
    }

    pub fn pid(&self, app_id: &str) -> Option<u32> {
        let procs = self.processes.lock().unwrap();
        procs.get(app_id).map(|running| running.pid)
    }

    pub fn failure(&self, app_id: &str) -> Option<super::error::ApiError> {
        self.processes
            .lock()
            .unwrap()
            .get_mut(app_id)
            .and_then(|r| {
                matches!(r.child.try_wait(), Ok(None))
                    .then(|| super::launch::stopped_failure(r.pid))
                    .flatten()
            })
    }

    fn is_running(&self, app_id: &str) -> bool {
        self.status(app_id) == AppStatus::Running
    }

    async fn wait_until_ready(&self, app: &ManagedApp) -> Result<(), String> {
        let Some(url) = app.url.as_deref() else {
            tokio::time::sleep(Duration::from_millis(500)).await;
            if self.status(&app.id) != AppStatus::Running {
                return Err("service exited immediately after start".to_string());
            }
            info!("Service for app '{}' is running", app.name);
            return Ok(());
        };
        let timeout_secs = app.launch_wait_timeout_secs.unwrap_or(30).max(1);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(timeout_secs);
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(2))
            .build()
            .map_err(|e| format!("Failed to create readiness client: {}", e))?;

        loop {
            if self.status(&app.id) != AppStatus::Running {
                return Err("service exited before it became ready".to_string());
            }

            match client.get(url).send().await {
                Ok(resp) if resp.status().is_success() || resp.status().is_redirection() => {
                    info!("Service for app '{}' is ready at {}", app.name, url);
                    return Ok(());
                }
                Ok(resp) => {
                    log::debug!("Service readiness returned {}", resp.status());
                }
                Err(err) => {
                    log::debug!("Service readiness check failed: {}", err);
                }
            }

            if tokio::time::Instant::now() >= deadline {
                return Err(format!(
                    "service did not become ready at {} within {}s",
                    url, timeout_secs
                ));
            }

            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }
}

pub fn has_launch_command(app: &ManagedApp) -> bool {
    app.launch_command
        .as_deref()
        .map(|cmd| !cmd.trim().is_empty())
        .unwrap_or(false)
}

pub fn service_log_path(app_id: &str) -> std::path::PathBuf {
    let dir = crate::paths::app_log_dir(app_id);
    let _ = fs::create_dir_all(&dir);
    dir.join("service.log")
}

/// Build the raw command for a background app: either the legacy `sh -c`, or
/// the shell-profile bootstrap when profile loading is enabled. Kept separate
/// from the filesystem/log setup so it can be tested without touching `$HOME`.
fn service_command(launch_command: &str, profile_homes: &[PathBuf]) -> Command {
    let mut cmd = if profile_homes.is_empty() {
        let mut cmd = Command::new("sh");
        cmd.arg("-c").arg(launch_command);
        cmd
    } else {
        // Loads $HOME/.profile and $HOME/.bashrc (real home first, app home
        // second) in a bash that has `source`, then runs the launch command in
        // that same shell with the loaded PATH.
        crate::shell_profile::app_command(launch_command, profile_homes)
    };
    super::native::configure_app_session(&mut cmd);
    cmd
}

fn build_service_command(app: &ManagedApp) -> Result<Command, String> {
    let launch_command = app
        .launch_command
        .as_deref()
        .map(str::trim)
        .filter(|cmd| !cmd.is_empty())
        .ok_or("missing launch_command")?;

    // The manager's HOME is the real user home; apply_std_command_isolation
    // below replaces it with the app's isolated HOME. Compute both before that
    // so the bootstrap can source the right files in the right order.
    let real_home = std::env::var_os("HOME").map(PathBuf::from);
    let app_home = crate::paths::prepare_app_home(&app.id)?;
    let profile_homes = crate::shell_profile::app_profile_homes(real_home.as_deref(), &app_home);

    let mut cmd = service_command(launch_command, &profile_homes);
    if let Some(cwd) = app
        .launch_cwd
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
    {
        cmd.current_dir(cwd);
    }

    if let Some(env_vars) = &app.launch_env_vars {
        for (key, value) in env_vars {
            cmd.env(key, value);
        }
    }

    crate::paths::apply_std_command_isolation(&mut cmd, &app.id)?;

    if let Ok(val) = std::env::var("WAYLAND_DISPLAY") {
        cmd.env("WAYLAND_DISPLAY", &val);
    }
    if let Ok(val) = std::env::var("XDG_RUNTIME_DIR") {
        cmd.env("XDG_RUNTIME_DIR", &val);
    }
    if let Ok(val) = std::env::var("DISPLAY") {
        cmd.env("DISPLAY", &val);
    }

    let log_file = service_log_path(&app.id);
    let stdout_file =
        fs::File::create(&log_file).map_err(|e| format!("Failed to create service log: {}", e))?;
    let stderr_file = stdout_file
        .try_clone()
        .map_err(|e| format!("Failed to clone service log: {}", e))?;
    cmd.stdout(Stdio::from(stdout_file));
    cmd.stderr(Stdio::from(stderr_file));

    Ok(cmd)
}

fn terminate_process_group(app_id: &str, running: &mut RunningService) {
    let pid = running.pid;
    let pgid = -(pid as i32);
    info!(
        "Stopping service process group for app {} (pid={}, pgid={})",
        app_id, pid, pgid
    );

    if unsafe { libc::kill(pgid, libc::SIGTERM) } != 0 {
        let err = std::io::Error::last_os_error();
        if err.raw_os_error() != Some(libc::ESRCH) {
            warn!(
                "Failed to send SIGTERM to service process group {} for app {}: {}",
                pgid, app_id, err
            );
        }
    }

    for _ in 0..20 {
        // A zombie leader would keep an otherwise empty group alive.
        let _ = running.child.try_wait();
        if unsafe { libc::kill(pgid, 0) } != 0 {
            let err = std::io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::ESRCH) {
                return;
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    }

    if unsafe { libc::kill(pgid, libc::SIGKILL) } != 0 {
        let err = std::io::Error::last_os_error();
        if err.raw_os_error() != Some(libc::ESRCH) {
            warn!(
                "Failed to send SIGKILL to service process group {} for app {}: {}",
                pgid, app_id, err
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[tokio::test]
    async fn watchdog_restarts_services_regardless_of_exit_status() {
        // Service commands load shell profiles. Isolate both homes from the host.
        if std::env::var_os("IVNC_SERVICE_TEST_CHILD").is_none() {
            let root = std::env::temp_dir().join(format!("ivnc-service-{}", uuid::Uuid::new_v4()));
            fs::create_dir_all(&root).unwrap();
            let result = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", std::thread::current().name().unwrap()])
                .env("IVNC_SERVICE_TEST_CHILD", "1")
                .env("HOME", &root)
                .env("IVNC_HOME", root.join("ivnc"))
                .output()
                .unwrap();
            fs::remove_dir_all(root).unwrap();
            assert!(result.status.success(), "{result:?}");
            return;
        }
        let store = crate::apps::store::AppStore::in_memory();
        let recovery = Arc::new(Recovery::new(PathBuf::new()));
        let manager = ServiceProcessManager::new(recovery.clone());
        let service = |id: &str, command: &str| {
            let mut app = ManagedApp::for_test(id, crate::apps::app::AppType::BackgroundApp);
            app.name = id.into();
            app.launch_command = Some(command.into());
            app
        };
        // A start that fails is reported and not retried.
        let broken = service("broken", "exit 1");
        store.add(&broken).unwrap();
        assert!(manager.start_and_wait(&broken).await.is_err());
        manager.watchdog_tick(&store);
        assert_eq!(manager.status("broken"), AppStatus::Stopped);
        assert!(recovery.ids(Instant::now()).is_empty());

        for (id, command) in [
            ("clean", "sleep 1; exit 0"),
            ("failed", "sleep 1; exit 1"),
            ("deleted", "sleep 1; exit 0"),
        ] {
            let mut app = service(id, command);
            manager.start_and_wait(&app).await.unwrap();
            while manager.status(id) == AppStatus::Running {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            assert_eq!(manager.status(id), AppStatus::Crashed);
            if id != "deleted" {
                app.launch_command = Some("exec sleep 15".into());
                store.add(&app).unwrap();
            }
        }
        assert_eq!(recovery.ids(Instant::now()), ["clean", "deleted", "failed"]);
        manager.watchdog_tick(&store);
        assert_eq!(recovery.ids(Instant::now()), ["clean", "failed"]);
        for id in ["clean", "failed"] {
            assert_eq!(manager.status(id), AppStatus::Running);
            manager.stop(id).await.unwrap();
        }
        manager.watchdog_tick(&store);
        assert!(recovery.ids(Instant::now()).is_empty());
    }

    #[tokio::test]
    async fn stubborn_services_wait_in_parallel_outside_the_process_table() {
        use std::io::Read;
        let recovery = Arc::new(Recovery::new(PathBuf::new()));
        let manager = ServiceProcessManager::new(recovery.clone());
        let ids = ["one", "two", "three"];
        for id in ids {
            let mut child = service_command("trap '' TERM; echo ready; exec sleep 15", &[])
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let mut ready = [0; 6];
            child.stdout.take().unwrap().read_exact(&mut ready).unwrap();
            assert_eq!(&ready, b"ready\n");
            recovery.started(id);
            let pid = child.id();
            manager
                .processes
                .lock()
                .unwrap()
                .insert(id.into(), RunningService { pid, child });
        }
        let start = Instant::now();
        for result in futures::future::join_all(ids.map(|id| manager.stop(id))).await {
            result.unwrap();
        }
        let elapsed = start.elapsed();
        assert!(
            elapsed >= Duration::from_secs(2) && elapsed < Duration::from_secs(4),
            "{elapsed:?}"
        );
        assert!(recovery.ids(Instant::now()).is_empty());
    }

    const COMMAND: &str = "ls /root/.nvm/versions/node/v26.13.1/bin/node; source /root/.bashrc; which node; which dsh; sleep 1000";

    #[test]
    fn no_profile_homes_uses_legacy_sh() {
        let cmd = service_command(COMMAND, &[]);
        assert_eq!(cmd.get_program(), "sh");
        let args: Vec<_> = cmd.get_args().collect();
        assert_eq!(args[0], "-c");
        assert_eq!(args[1], COMMAND);
    }

    #[test]
    fn profile_homes_use_bash_bootstrap_with_real_home_first() {
        let homes = vec![
            PathBuf::from("/root"),
            PathBuf::from("/root/.ivnc/apps/x/home"),
        ];
        let cmd = service_command(COMMAND, &homes);
        assert!(cmd.get_program().to_string_lossy().ends_with("/bash"));
        let args: Vec<_> = cmd.get_args().collect();
        // $0 is the original command (with `source`), homes follow in order.
        assert_eq!(args[5], COMMAND);
        assert_eq!(args[6], "/root");
        assert_eq!(args[7], "/root/.ivnc/apps/x/home");
        let script = args[4].to_str().unwrap();
        assert!(script.contains("eval \"$0\""));
    }

    #[test]
    fn app_home_is_resolved_for_profile_homes() {
        // prepare_app_home returns the per-app isolated HOME under $IVNC_HOME.
        let home = crate::paths::prepare_app_home("svc-test").unwrap();
        assert!(home.is_absolute());
        assert!(home.to_string_lossy().contains("apps/svc-test/home"));
    }
}
