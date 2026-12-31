use super::app::{AppStatus, AppType, ManagedApp};
use super::datadir;
use super::desktop::shell_quote;
use super::desktop_entry;
use super::error::ApiError;
use super::native;
use super::process::ProcessManager;
use super::service_process::{self, ServiceProcessManager};
use super::skills::{self, SkillStore};
use super::state_recovery::Recovery;
use super::store::{validate_app_name, AppStore, OrderedApps};
use crate::agent::store::{memory_io, AgentStore};
use crate::proxy_panel::{ProxyPanelManager, BUILTIN_MIAO_ID, MIAO_START_TIMEOUT_SECS};
use axum::{
    body::Body,
    extract::{Path, Query, State},
    http::{header, StatusCode},
    response::Response,
    routing::{get, post, put},
    Router,
};
use serde_json::json;
use std::collections::{HashMap, HashSet};
use std::os::unix::fs::PermissionsExt;
use std::sync::{Arc, Mutex};
use std::time::Instant;

mod market_api;

pub struct AppsState {
    pub shared: std::sync::OnceLock<std::sync::Weak<crate::web::SharedState>>,
    pub remote: Arc<crate::remote::store::RemoteStore>,
    pub remote_health: Arc<crate::remote::gateway::RemoteHealthCache>,
    pub proxy_panel: Arc<ProxyPanelManager>,
    pub store: Arc<AppStore>,
    pub(crate) skills: SkillStore,
    market: Arc<super::market::Sources>,
    pub process: ProcessManager,
    pub service: ServiceProcessManager,
    recovery: Arc<Recovery>,
    /// Remote applications the user started; only these are connected.
    started: Mutex<HashSet<String>>,
    config_operations: tokio::sync::Mutex<()>,
    #[cfg(test)]
    test_entries: std::path::PathBuf,
    #[cfg(test)]
    test_memories: std::sync::OnceLock<Arc<AgentStore>>,
    /// Wakes the monitor early, e.g. to connect a remote application just started.
    wake: tokio::sync::Notify,
    /// Set when the application list may have changed; the monitor reads it again.
    apps_changed: std::sync::atomic::AtomicBool,
    worker_clipboards: tokio::sync::Mutex<HashMap<String, (String, bool)>>,
}

impl AppsState {
    fn memory_store(&self, create: bool) -> Result<Option<Arc<AgentStore>>, ApiError> {
        #[cfg(test)]
        if self.shared.get().is_none() {
            return Ok(Some(
                self.test_memories
                    .get_or_init(|| Arc::new(AgentStore::in_memory()))
                    .clone(),
            ));
        }
        self.shared
            .get()
            .and_then(std::sync::Weak::upgrade)
            .ok_or_else(memory_io)?
            .app_memory_store(create)
            .map_err(|_| memory_io())
    }

    fn desktop_entry_base(&self) -> Option<&std::path::Path> {
        #[cfg(test)]
        {
            Some(&self.test_entries)
        }
        #[cfg(not(test))]
        {
            None
        }
    }

    fn write_desktop_entry(&self, app: &ManagedApp) -> Result<std::path::PathBuf, String> {
        desktop_entry::ensure_app_entry_in(app, self.desktop_entry_base())
    }

    pub fn new(proxy_panel: Arc<ProxyPanelManager>) -> Result<Self, String> {
        crate::paths::migrate_legacy();
        crate::paths::ensure_layout()?;
        let store = Arc::new(AppStore::new()?);
        ensure_builtin_apps(&store)?;
        ensure_builtin_miao(&store)?;
        let skills = SkillStore::new(&crate::paths::ivnc_home());
        super::market::update_official_skills(&store, &skills);
        proxy_panel.start_watchdog();
        let remote = Arc::new(crate::remote::store::RemoteStore::new()?);
        let recovery = Arc::new(Recovery::new(crate::paths::app_running_state()));
        let mut process = ProcessManager::new(
            remote.clone(),
            crate::remote::worker::runtimes_dir(),
            recovery.clone(),
        );
        process.set_store(store.clone());
        let service = ServiceProcessManager::new(recovery.clone());
        service.set_store(store.clone());
        Ok(Self {
            shared: std::sync::OnceLock::new(),
            remote,
            remote_health: Default::default(),
            proxy_panel,
            store,
            process,
            service,
            recovery,
            started: Mutex::new(HashSet::new()),
            skills,
            market: super::market::Sources::new(&crate::paths::ivnc_home()),
            config_operations: Default::default(),
            #[cfg(test)]
            test_memories: Default::default(),
            #[cfg(test)]
            test_entries: std::env::temp_dir()
                .join(format!("ivnc-api-entries-{}", uuid::Uuid::new_v4())),
            wake: tokio::sync::Notify::new(),
            apps_changed: std::sync::atomic::AtomicBool::new(true),
            worker_clipboards: Default::default(),
        })
    }

    /// Keeps the taskbar's application tabs current without any request: runtimes
    /// become ready, crash or are restarted by the watchdog, and remote
    /// applications change state on their instance.
    /// The monitor alone publishes the tabs. The application list is read again
    /// only after `refresh_stream_apps`; the periodic pass only checks runtimes.
    pub fn start_monitor(self: &Arc<Self>) {
        let apps = self.clone();
        tokio::spawn(async move {
            let mut listed = OrderedApps::default();
            loop {
                let started: Vec<String> = apps.started.lock().unwrap().iter().cloned().collect();
                crate::remote::gateway::refresh_remote_health(apps.clone(), started);
                // Listing applications opens databases, and runtimes publish
                // their state in files.
                let state = apps.clone();
                let previous = std::mem::take(&mut listed);
                let since = Instant::now();
                listed = tokio::task::spawn_blocking(move || {
                    if let Err(e) = state.recovery.sync(Instant::now()) {
                        log::warn!("Failed to save running apps: {e}");
                    }
                    state.publish_stream_apps(previous)
                })
                .await
                .unwrap_or_default();
                // A start or stop must not wait on clipboard HTTP timeouts.
                tokio::select! {
                    _ = apps.recovery.changed(since) => {}
                    _ = apps.publish_unread() => {}
                    _ = async {
                        apps.sync_worker_clipboards().await;
                        tokio::select! {
                            _ = tokio::time::sleep(std::time::Duration::from_secs(2)) => {}
                            _ = apps.wake.notified() => {}
                        }
                    } => {}
                }
            }
        });
    }

    // While the monitor waits, update counts on its existing snapshot.
    // A burst must not re-read runtime files or restart clipboard sync.
    async fn publish_unread(&self) {
        loop {
            self.process.notifications.changed.notified().await;
            if let Some(shared) = self.shared.get().and_then(std::sync::Weak::upgrade) {
                let mut snapshot = shared.taskbar_apps();
                for tab in &mut snapshot.apps {
                    tab.unread = self.process.notifications.unread(&tab.id);
                }
                shared.set_taskbar_apps(snapshot);
            }
        }
    }

    /// Asks the monitor to publish the taskbar's application tabs again, e.g.
    /// after an application was added, renamed, started or stopped. Cheap enough
    /// for any thread.
    pub fn refresh_stream_apps(&self) {
        self.apps_changed
            .store(true, std::sync::atomic::Ordering::SeqCst);
        self.wake.notify_one();
    }

    pub fn refresh_window_apps(&self) {
        self.wake.notify_one();
    }

    /// Owner policy reaches existing workers as well as new launches. Cache
    /// only acknowledged generations; failed/starting workers are retried by
    /// the monitor. Never change settings on a remote source instance.
    pub async fn sync_worker_clipboards(&self) -> usize {
        use futures::{stream, StreamExt};
        let mut synced = self.worker_clipboards.lock().await;
        let Some(shared) = self.shared.get().and_then(std::sync::Weak::upgrade) else {
            return 0;
        };
        let enabled = shared.runtime_settings.binary_clipboard_enabled();
        let ids = self.process.worker_ids();
        synced.retain(|id, _| ids.contains(id));
        let client = match reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(std::time::Duration::from_secs(2))
            .build()
        {
            Ok(client) => client,
            Err(_) => return ids.len(),
        };
        let mut starting = 0;
        let pending: Vec<_> = ids
            .into_iter()
            .filter_map(|id| {
                let endpoint = match crate::remote::worker::endpoint(&id) {
                    Ok(endpoint) => endpoint,
                    Err(_) => {
                        starting += 1;
                        return None;
                    }
                };
                if synced.get(&id) == Some(&(endpoint.generation.clone(), enabled)) {
                    return None;
                }
                Some((id, endpoint))
            })
            .collect();
        let results = stream::iter(pending.into_iter().map(|(id, endpoint)| {
            let client = client.clone();
            async move {
                let ok = client
                    .put(format!(
                        "http://127.0.0.1:{}/api/console/clipboard-policy",
                        endpoint.port
                    ))
                    .basic_auth("worker", Some(&endpoint.password))
                    .json(&json!({"enabled":enabled}))
                    .send()
                    .await
                    .is_ok_and(|r| r.status().is_success());
                (id, endpoint.generation, ok)
            }
        }))
        .buffer_unordered(8)
        .collect::<Vec<_>>()
        .await;
        let mut failures = starting;
        for (id, generation, ok) in results {
            if ok {
                synced.insert(id, (generation, enabled));
            } else {
                failures += 1;
            }
        }
        failures
    }

    /// Publishes the applications shown as taskbar tabs: local applications in
    /// their own runtime, and started remote applications. Returns the list it
    /// used, which is `listed` unless the applications changed.
    fn publish_stream_apps(&self, listed: OrderedApps) -> OrderedApps {
        let listed = if self
            .apps_changed
            .swap(false, std::sync::atomic::Ordering::SeqCst)
        {
            match self.store.list_ordered() {
                Ok(apps) => apps,
                Err(e) => {
                    log::warn!("Cannot list application tabs: {}", e);
                    // Retried on the next pass.
                    self.apps_changed
                        .store(true, std::sync::atomic::Ordering::SeqCst);
                    return listed;
                }
            }
        } else {
            listed
        };
        if let Some(shared) = self.shared.get().and_then(std::sync::Weak::upgrade) {
            shared.set_taskbar_apps(crate::web::shared::TaskbarApps {
                apps: self.stream_apps(&listed.apps),
                order: listed.order.clone(),
                window_apps: self.process.apps_for_clients(&shared.window_pids()),
                names: listed
                    .apps
                    .iter()
                    .map(|app| {
                        (
                            app.id.clone(),
                            crate::web::shared::TaskbarAppName {
                                name: app.name.clone(),
                                name_revision: app.name_revision,
                                can_rename: app.id != BUILTIN_MIAO_ID,
                            },
                        )
                    })
                    .collect(),
            });
        }
        listed
    }

    fn stream_apps(&self, apps: &[ManagedApp]) -> Vec<crate::web::shared::StreamApp> {
        apps.iter()
            .filter_map(|app| {
                let (kind, status, preview_supported) = match app.app_type {
                    AppType::DesktopApp if self.process.in_worker(&app.id) == Some(true) => {
                        match self.process.status(&app.id) {
                            AppStatus::Starting => ("shared", "starting", true),
                            AppStatus::Running => ("shared", "running", true),
                            _ => return None,
                        }
                    }
                    AppType::RemoteApp if self.remote_started(&app.id) => {
                        let health = self.remote_health.get(&app.id);
                        (
                            "remote",
                            health.as_ref().map_or("connecting", |h| h.state),
                            health.is_some_and(|h| h.preview_supported),
                        )
                    }
                    _ => return None,
                };
                Some(crate::web::shared::StreamApp {
                    id: app.id.clone(),
                    name: app.name.clone(),
                    name_revision: app.name_revision,
                    can_rename: app.id != BUILTIN_MIAO_ID,
                    icon_version: app.web.as_ref().and_then(|c| c.icon_version()),
                    kind,
                    status,
                    preview_supported,
                    unread: self.process.notifications.unread(&app.id),
                })
            })
            .collect()
    }

    pub fn remote_started(&self, id: &str) -> bool {
        self.started.lock().unwrap().contains(id)
    }

    /// The connection state of a remote application and why it is not connected.
    pub fn remote_state(&self, id: &str) -> (&'static str, Option<ApiError>) {
        if !self.remote_started(id) {
            return ("disconnected", None);
        }
        self.remote_health
            .get(id)
            .map_or(("connecting", None), |h| (h.state, h.detail))
    }

    /// Whether the live process needs to change its runtime at the next restart.
    pub fn restart_required(&self, app: &ManagedApp, sharing: bool) -> bool {
        self.process
            .in_worker(&app.id)
            .is_some_and(|worker| worker != app.uses_worker(sharing))
    }

    pub fn revoke_views(&self, id: &str, reason: crate::remote::media::StopReason) {
        if let Some(shared) = self.shared.get().and_then(std::sync::Weak::upgrade) {
            shared.app_views.revoke(id, false, reason);
            shared.media_router.revoke(id, false, reason);
        }
    }

    pub fn begin_shutdown(&self) {
        self.recovery.freeze(Instant::now());
    }

    /// Also used at upgrade step zero. An upgrade may fail, so it must not
    /// freeze the live list until shutdown is actually requested.
    pub async fn save_running_state(&self) -> Result<(), String> {
        let recovery = self.recovery.clone();
        tokio::task::spawn_blocking(move || recovery.sync(Instant::now()))
            .await
            .map_err(|e| e.to_string())?
    }

    pub async fn shutdown_running_apps_with_state(&self) -> Result<(), String> {
        self.begin_shutdown();
        let saved = self.save_running_state().await;
        // Even if the disk is full, stop every process group.
        let ids = self.recovery.ids(Instant::now());
        futures::future::join_all(ids.into_iter().map(|id| async move {
            match self.store.get(&id) {
                Ok(app) => {
                    if let Err(err) = self.stop_app_processes(&app).await {
                        if err.code != "app_not_running" {
                            log::warn!("Failed to stop app {id} during shutdown: {err}");
                        }
                    }
                }
                Err(err) => log::warn!("App {id} disappeared before shutdown: {err}"),
            }
        }))
        .await;
        saved
    }

    pub async fn initialize_running_apps(&self) {
        if let Err(e) = self
            .restore_running_state(|app| async move { self.start_app_processes(&app).await })
            .await
        {
            log::warn!("Failed to restore running apps: {e}");
        }
        let restored = Instant::now();
        if let Err(e) = self.start_autostart_apps().await {
            log::warn!("Failed to start autostart apps: {e}");
        }
        self.recovery.enable(restored);
    }

    // Autostart must not reopen a closed desktop or bypass a watchdog retry.
    fn already_started(&self, app: &ManagedApp) -> bool {
        matches!(app.app_type, AppType::DesktopApp | AppType::BackgroundApp)
            && self.recovery.started_during_init(&app.id)
    }

    async fn restore_running_state<F>(&self, start: impl Fn(ManagedApp) -> F) -> Result<(), String>
    where
        F: std::future::Future<Output = Result<Option<u32>, ApiError>>,
    {
        use tokio::time::{sleep, sleep_until, Duration, Instant};
        let deadline = Instant::now() + Duration::from_secs(10);
        let recovery = self.recovery.clone();
        let store = self.store.clone();
        let mut ids = tokio::task::spawn_blocking(move || recovery.prepare(&store))
            .await
            .map_err(|e| e.to_string())??;
        let busy = |id: &str| {
            Instant::now() < deadline
                && crate::remote::worker::runtime_busy(&self.process.runtime_dir(id))
        };
        let mut waiting = Vec::<String>::new();
        while !self.recovery.frozen() {
            let retry_at = deadline.min(Instant::now() + Duration::from_millis(100));
            // Poll only the locks. Read current settings and recheck manual starts on release.
            ids.extend(
                waiting.extract_if(.., |id| self.recovery.started_during_init(id) || !busy(id)),
            );
            for app_id in ids.drain(..) {
                if self.recovery.frozen() {
                    return Ok(());
                }
                match self.store.get(&app_id) {
                    Ok(app) if self.already_started(&app) => continue,
                    Ok(app) if app.app_type == AppType::DesktopApp && busy(&app_id) => {
                        waiting.push(app_id)
                    }
                    Ok(app) => {
                        log::info!("Restoring app: {} ({})", app.name, app_id);
                        if let Err(e) = start(app).await {
                            log::warn!("Failed to restore app {app_id}: {e}");
                        } else {
                            // Small delay between starts to avoid overwhelming the system
                            sleep(Duration::from_millis(500)).await;
                        }
                    }
                    Err(e) => log::warn!("App {app_id} not found in store: {e}"),
                }
            }
            if waiting.is_empty() || self.recovery.frozen() {
                break;
            }
            sleep_until(retry_at).await;
        }
        Ok(())
    }

    pub async fn start_autostart_apps(&self) -> Result<(), String> {
        let apps = self.store.list()?;
        for app in apps
            .iter()
            .filter(|app| app.autostart && app.id != BUILTIN_MIAO_ID)
        {
            if self.recovery.frozen() {
                break;
            }
            if self.already_started(app) {
                continue;
            }
            let result = self.start_app_processes(app).await.map(|_| ());

            match result {
                Ok(()) => log::info!("Autostart app started: {} ({})", app.name, app.id),
                Err(e) if e.code == "app_already_running" => {
                    log::debug!("Autostart app already running: {} ({})", app.name, app.id)
                }
                Err(e) => log::warn!("Failed to autostart app {} ({}): {}", app.name, app.id, e),
            }
        }
        Ok(())
    }

    pub(crate) async fn start_app(
        &self,
        id: &str,
        validate: impl FnOnce(&ManagedApp) -> Result<(), ApiError>,
    ) -> Result<(Option<u32>, Option<String>), (StatusCode, ApiError)> {
        let _configuration = self.config_operations.lock().await;
        if id == BUILTIN_MIAO_ID && !self.proxy_panel.status().enabled {
            return Err((
                StatusCode::FORBIDDEN,
                ApiError::new("proxy_disabled", "Proxy disabled by administrator"),
            ));
        }
        let app = self
            .store
            .get(id)
            .map_err(|e| (StatusCode::NOT_FOUND, e.into()))?;
        // The configuration may have changed while the caller waited for the lock.
        validate(&app).map_err(|e| (StatusCode::FORBIDDEN, e))?;
        match self.start_app_processes(&app).await {
            Ok(pid) => {
                let generation = if app.app_type == AppType::DesktopApp {
                    self.process.worker_generation(id, pid)
                } else {
                    None
                };
                Ok((pid, generation))
            }
            Err(e) if e.code == "app_already_running" => Ok((self.app_pid(&app), None)),
            Err(e) => {
                if app.app_type == AppType::DesktopApp {
                    if e.code == "app_runtime_timeout" {
                        let _ = self.stop_app_processes(&app).await;
                    }
                    self.process.record_failure(id, e.clone());
                }
                Err((StatusCode::INTERNAL_SERVER_ERROR, e.or("app_start_failed")))
            }
        }
    }

    pub(crate) async fn stop_worker(
        self: Arc<Self>,
        id: String,
        generation: String,
    ) -> Result<(), ApiError> {
        let _configuration = self.config_operations.lock().await;
        let app = self.store.get(&id)?;
        if app.app_type != AppType::DesktopApp || id == BUILTIN_MIAO_ID {
            return Err("This is no longer a local desktop application".into());
        }
        let state = self.clone();
        let result = tokio::task::spawn_blocking(move || {
            state.process.stop_if(&id, || {
                if state.process.worker_generation(&id, None) != Some(generation) {
                    return Err(
                        "Cannot close this application. It was stopped or restarted.".into(),
                    );
                }
                state.revoke_views(&id, crate::remote::media::StopReason::Stopped);
                Ok(())
            })
        })
        .await
        .map_err(|e| e.to_string())?;
        self.refresh_stream_apps();
        result
    }

    async fn start_app_processes(&self, app: &ManagedApp) -> Result<Option<u32>, ApiError> {
        let result = self.launch_app(app).await;
        self.refresh_stream_apps();
        result
    }

    async fn launch_app(&self, app: &ManagedApp) -> Result<Option<u32>, ApiError> {
        if self.recovery.frozen() {
            return Err("iVnc is shutting down".into());
        }
        if app.id == BUILTIN_MIAO_ID {
            return Ok(self.proxy_panel.start().await?);
        }
        match app.app_type {
            AppType::DesktopApp => {
                // Building a command opens databases.
                let (process, launch) = (self.process.clone(), app.clone());
                let pid = tokio::task::spawn_blocking(move || process.start(&launch))
                    .await
                    .map_err(|e| e.to_string())??;
                // Show the tab while the runtime starts.
                self.refresh_stream_apps();
                for _ in 0..900 {
                    if self.desktop_ready(&app.id)? {
                        return Ok(Some(pid));
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                }
                Err(ApiError::new(
                    "app_runtime_timeout",
                    "Application runtime did not become ready; check its log",
                ))
            }
            AppType::BackgroundApp => {
                if !service_process::has_launch_command(app) {
                    return Err(ApiError::new(
                        "launch_command_required",
                        "background app requires launch_command",
                    ));
                }
                Ok(self.service.start_and_wait(app).await?)
            }
            AppType::RemoteApp => {
                // The process runs on B; starting connects to it.
                self.remote.target(&app.id)?;
                let mut started = self.started.lock().unwrap();
                if !started.insert(app.id.clone()) {
                    return Err(ApiError::new(
                        "app_already_running",
                        "App is already running",
                    ));
                }
                if !self.recovery.started(&app.id) {
                    started.remove(&app.id);
                    return Err("iVnc is shutting down".into());
                }
                drop(started);
                self.remote_health.forget(&app.id);
                self.wake.notify_one();
                Ok(None)
            }
            AppType::CliApp => Err(ApiError::new(
                "cli_not_startable",
                "CLI apps are one-shot tools and cannot be started",
            )),
        }
    }

    fn desktop_ready(&self, id: &str) -> Result<bool, ApiError> {
        let status = self.process.status(id);
        match status {
            AppStatus::Running => Ok(true),
            AppStatus::Starting => Ok(false),
            _ => {
                if let Some(error) = self.process.failure(id) {
                    return Err(error);
                }
                // A window can already have opened and closed before the first
                // health check. A clean close is still a successful launch.
                if status == AppStatus::Stopped {
                    return Ok(true);
                }
                Err(
                    match crate::remote::worker::failure(&self.process.runtime_dir(id)) {
                        Some(failure) => failure.message.into(),
                        None => ApiError::new(
                            "app_runtime_failed",
                            "Application runtime failed to start; see the application log",
                        ),
                    },
                )
            }
        }
    }

    async fn stop_app_processes(&self, app: &ManagedApp) -> Result<(), ApiError> {
        self.revoke_views(&app.id, crate::remote::media::StopReason::Stopped);
        if app.id == BUILTIN_MIAO_ID {
            return Ok(self.proxy_panel.stop().await?);
        }
        let result = match app.app_type {
            AppType::DesktopApp => {
                let (process, id) = (self.process.clone(), app.id.clone());
                tokio::task::spawn_blocking(move || process.stop(&id))
                    .await
                    .map_err(|e| e.to_string())?
            }
            AppType::BackgroundApp => self.service.stop(&app.id).await.map_err(ApiError::from),
            AppType::RemoteApp => {
                let mut started = self.started.lock().unwrap();
                started.remove(&app.id);
                self.recovery.stopped(&app.id);
                drop(started);
                self.remote_health.forget(&app.id);
                Ok(())
            }
            AppType::CliApp => Ok(()),
        };
        self.refresh_stream_apps();
        result
    }

    async fn restart_app_processes(&self, app: &ManagedApp) -> Result<Option<u32>, ApiError> {
        if app.id == BUILTIN_MIAO_ID {
            return Ok(self.proxy_panel.restart().await?);
        }
        let _ = self.stop_app_processes(app).await;
        self.start_app_processes(app).await
    }

    pub fn app_status(&self, app: &ManagedApp) -> AppStatus {
        if app.id == BUILTIN_MIAO_ID {
            let status = self.proxy_panel.status();
            return if status.running {
                AppStatus::Running
            } else if status.desired_running {
                AppStatus::Crashed
            } else {
                AppStatus::Stopped
            };
        }
        match app.app_type {
            AppType::DesktopApp => self.process.status(&app.id),
            AppType::BackgroundApp => self.service.status(&app.id),
            AppType::RemoteApp if self.remote_started(&app.id) => AppStatus::Running,
            AppType::CliApp | AppType::RemoteApp => AppStatus::Stopped,
        }
    }

    fn app_pid(&self, app: &ManagedApp) -> Option<u32> {
        if app.id == BUILTIN_MIAO_ID {
            return self.proxy_panel.status().pid;
        }
        match app.app_type {
            AppType::DesktopApp => self.process.pid(&app.id),
            AppType::BackgroundApp => self.service.pid(&app.id),
            AppType::CliApp | AppType::RemoteApp => None,
        }
    }

    pub async fn start_builtin_apps(&self) -> Result<(), String> {
        let app = self.store.get(BUILTIN_MIAO_ID)?;
        if self.proxy_panel.autostart(app.autostart) && self.proxy_panel.status().enabled {
            self.proxy_panel.start().await?;
        } else {
            self.proxy_panel.cleanup_inactive_instance().await?;
        }
        Ok(())
    }
}

#[cfg(test)]
impl AppsState {
    /// An application manager with in-memory stores and its files in a new
    /// temporary directory, never in `$IVNC_HOME`.
    pub(crate) fn for_test(
        proxy_ip: Option<std::net::IpAddr>,
        autostart_override: Option<bool>,
    ) -> Arc<Self> {
        let store = Arc::new(AppStore::in_memory());
        ensure_builtin_miao(&store).unwrap();
        let remote = Arc::new(crate::remote::store::RemoteStore::in_memory());
        let root =
            std::env::temp_dir().join(format!("ivnc-apps-{} space'quote", uuid::Uuid::new_v4()));
        let recovery = Arc::new(Recovery::new(root.join("app_running_state.json")));
        Arc::new(Self {
            shared: std::sync::OnceLock::new(),
            remote: remote.clone(),
            remote_health: Default::default(),
            store,
            proxy_panel: Arc::new(ProxyPanelManager::isolated(
                false,
                &root,
                proxy_ip,
                autostart_override,
            )),
            process: ProcessManager::new(remote, root.join("runtimes"), recovery.clone()),
            service: ServiceProcessManager::new(recovery.clone()),
            recovery,
            started: Mutex::new(HashSet::new()),
            config_operations: Default::default(),
            skills: SkillStore::new(&root),
            market: super::market::Sources::new(&root),
            test_memories: Default::default(),
            test_entries: root.join("desktop-entries"),
            wake: tokio::sync::Notify::new(),
            apps_changed: std::sync::atomic::AtomicBool::new(true),
            worker_clipboards: Default::default(),
        })
    }
}

fn ensure_builtin_miao(store: &AppStore) -> Result<(), String> {
    match store.get_optional(BUILTIN_MIAO_ID)? {
        Some(mut app) => {
            // Preserve the startup preference saved by older versions across upgrades.
            if app.app_type != AppType::BackgroundApp {
                app.app_type = AppType::BackgroundApp;
                store.update(&app)?;
            }
        }
        None => {
            // Names are unique; a user-created Miao app must not disable all app management.
            let names: Vec<_> = store.list()?.into_iter().map(|app| app.name).collect();
            let mut name = "Miao".to_string();
            let mut suffix = 1;
            while names.contains(&name) {
                name = format!("Miao (iVnc {suffix})");
                suffix += 1;
            }
            store.add(&ManagedApp {
                id: BUILTIN_MIAO_ID.into(),
                name,
                app_type: AppType::BackgroundApp,
                autostart: true,
                url: None,
                launch_command: None,
                launch_env_vars: None,
                launch_cwd: None,
                launch_wait_timeout_secs: None,
                exec_command: None,
                env_vars: None,
                desktop_launch: Default::default(),
                independent_runtime: false,
                market: None,
                web: None,
                chrome: None,
                proxy_url: None,
                cli_binary_path: None,
                cli_env_vars: None,
                created_at: chrono_now(),
                sort_order: 0,
                name_revision: 0,
            })?;
        }
    }
    Ok(())
}

fn ensure_builtin_apps(store: &Arc<AppStore>) -> Result<(), String> {
    for app in store.list()? {
        let is_builtin_terminal = app.id == "builtin-terminal"
            || (app.name == "Terminal" && app.exec_command.as_deref() == Some("alacritty"));
        if is_builtin_terminal {
            match store.delete(&app.id) {
                Ok(()) => log::info!("Removed legacy built-in desktop terminal app: {}", app.id),
                Err(err) => log::warn!("Failed to remove legacy terminal app {}: {}", app.id, err),
            }
        }
    }
    ensure_builtin_chrome(store)?;
    if let Some(app) = store.get_optional("builtin-chrome")? {
        if let Err(error) = desktop_entry::ensure_app_entry(&app) {
            // A temporarily unavailable external profile must not prevent
            // the user from opening the console to repair its configuration.
            log::warn!("Could not refresh built-in Chrome desktop entry: {error}");
        } else if !store
            .list()?
            .iter()
            .any(|other| other.id != app.id && other.name == "Chrome")
        {
            if let Err(error) = desktop_entry::retire_legacy_chrome_entry() {
                log::warn!("Could not retire legacy Chrome desktop entry: {error}");
            }
        }
    }
    remove_builtin_agent_browser_cli(store)?;
    Ok(())
}

fn ensure_builtin_chrome(store: &AppStore) -> Result<(), String> {
    match store.get_optional("builtin-chrome")? {
        Some(mut app) => {
            let was_legacy = app.app_type != AppType::DesktopApp;
            app.app_type = AppType::DesktopApp;
            app.url = None;
            if was_legacy {
                app.launch_command = None;
                app.launch_env_vars = None;
                app.launch_cwd = None;
                app.launch_wait_timeout_secs = None;
            }
            if let Err(error) = super::chrome::migrate_builtin(&mut app) {
                log::warn!("Could not refresh built-in Chrome configuration: {error}; retaining saved settings");
                return Ok(());
            }
            if let Err(error) = store.update(&app) {
                if error.code.starts_with("chrome_") {
                    log::warn!("Could not refresh built-in Chrome configuration: {error}; retaining saved settings");
                } else {
                    return Err(error.into());
                }
            }
        }
        None => {
            let mut app = ManagedApp {
                id: "builtin-chrome".into(),
                name: "Chrome".into(),
                app_type: AppType::DesktopApp,
                autostart: false,
                url: None,
                launch_command: None,
                launch_env_vars: None,
                launch_cwd: None,
                launch_wait_timeout_secs: None,
                exec_command: None,
                env_vars: None,
                desktop_launch: Default::default(),
                independent_runtime: true,
                market: None,
                web: None,
                chrome: Some(super::chrome::ChromeConfig::builtin()),
                proxy_url: None,
                cli_binary_path: None,
                cli_env_vars: None,
                created_at: chrono_now(),
                sort_order: 0,
                name_revision: 0,
            };
            super::chrome::refresh_command(&mut app)?;
            let mut result = store.add(&app);
            if result
                .as_ref()
                .is_err_and(|error| error.code == "chrome_port_conflict")
            {
                // This is only an initial default, never an explicit saved
                // setting. A different app may already own the default port.
                app.chrome.as_mut().unwrap().debug_port = None;
                super::chrome::refresh_command(&mut app)?;
                result = store.add(&app);
            }
            match result {
                Ok(()) => {}
                Err(error) if error.code == "app_name_exists" => {}
                Err(error) => return Err(error.into()),
            }
        }
    }
    Ok(())
}

fn remove_builtin_agent_browser_cli(store: &AppStore) -> Result<(), String> {
    match store.delete("builtin-agent-browser") {
        Ok(()) => log::info!("Removed built-in agent-browser CLI app"),
        Err(err) if err.code == "app_not_found" => {}
        Err(err) => return Err(err.to_string()),
    }
    Ok(())
}

/// Build the built-in Chrome launch command. When `proxy_url` is set it is
/// injected directly as `--proxy-server=<url>`; an empty value means no proxy.
/// Proxy configuration is a user setting stored on the app, not read from a
/// runtime file, so Chrome no longer follows the built-in proxy dynamically.
#[cfg(test)]
pub(super) fn builtin_chrome_command(proxy_url: Option<&str>) -> Result<String, String> {
    let data_dir = crate::paths::chrome_profile();
    let crash_dir = crate::paths::chrome_crash_dumps_dir();
    let data_dir = shell_quote(&data_dir.to_string_lossy());
    let crash_dir = shell_quote(&crash_dir.to_string_lossy());
    let debug_port = chrome_devtools_port();
    let proxy_arg = proxy_url
        .filter(|url| !url.is_empty())
        .map(|url| format!(" --proxy-server={}", shell_quote(url)))
        .unwrap_or_default();
    Ok(format!(
        r#"profile_dir={data_dir};
crash_dir={crash_dir};
rm -f "$profile_dir/SingletonLock" "$profile_dir/SingletonSocket" "$profile_dir/SingletonCookie";
exec google-chrome{proxy_arg} --user-data-dir="$profile_dir" --crash-dumps-dir="$crash_dir" --remote-debugging-host=0.0.0.0 --remote-debugging-port={debug_port} --ozone-platform=wayland --class=ivnc-chrome-windowed --test-type --no-first-run --no-default-browser-check --disable-features=MediaRouter --disable-background-networking --disable-process-singleton --no-sandbox --disable-setuid-sandbox --disable-dev-shm-usage
"#
    ).replace('\n', " "))
}

/// DevTools remote-debugging port the built-in Chrome is launched with
/// (see `builtin_chrome_command`). Overridable via `IVNC_CHROME_DEBUG_PORT`
/// so multiple instances (or a sandboxed test instance) don't collide on 9222.
pub(crate) fn chrome_devtools_port() -> u16 {
    std::env::var("IVNC_CHROME_DEBUG_PORT")
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .filter(|port| *port != 0)
        .unwrap_or(9222)
}

pub fn router(state: Arc<AppsState>) -> Router {
    Router::new()
        .route("/api/market", get(market_api::list))
        .route("/api/market/install", post(market_api::install))
        .route("/api/market/adopt", post(market_api::adopt))
        .route("/api/market/update", post(market_api::update))
        // Axum prioritizes literal paths over {id} even for other methods.
        // "preview" and "refresh" are both valid source IDs.
        .route(
            "/api/market/sources/preview",
            post(market_api::preview)
                .delete(|state| market_api::remove(state, Path("preview".into()))),
        )
        .route("/api/market/sources", post(market_api::add))
        .route(
            "/api/market/sources/{id}",
            axum::routing::delete(market_api::remove),
        )
        .route(
            "/api/market/sources/refresh",
            post(market_api::refresh)
                .delete(|state| market_api::remove(state, Path("refresh".into()))),
        )
        .route("/api/apps", get(list_apps).post(add_app))
        .route("/api/apps/installed", get(installed_apps))
        .route("/api/apps/order", get(get_order).put(reorder_apps))
        .route("/api/apps/launch-context", get(launch_context))
        .route(
            "/api/apps/desktop-presets",
            get(desktop_presets).post(desktop_presets_for_app),
        )
        .route("/api/apps/chrome-preview", post(chrome_preview))
        .route("/api/apps/{id}/name", put(rename_app))
        .route("/api/apps/{id}/skills", get(list_skills))
        .route(
            "/api/apps/{id}/skills/{name}",
            put(save_skill).delete(delete_skill),
        )
        .route(
            "/api/apps/{id}/memories",
            get(list_memories).post(create_memory),
        )
        .route(
            "/api/apps/{id}/memories/{entry}",
            put(update_memory).delete(delete_memory),
        )
        .route(
            "/api/apps/{id}",
            get(get_app).put(update_app).delete(delete_app),
        )
        .route("/api/apps/{id}/start", post(start_app))
        .route("/api/apps/{id}/stop", post(stop_app))
        .route("/api/apps/{id}/restart", post(restart_app))
        .route("/api/apps/{id}/data-size", get(data_size))
        .route("/api/apps/{id}/clear-data", post(clear_data))
        .route("/api/apps/{id}/icon", get(app_icon))
        .route("/api/apps/{id}/logs", get(get_logs))
        .route("/api/apps/{id}/launch-info", get(get_launch_info))
        .with_state(state)
}

async fn with_skill_lock(
    state: Arc<AppsState>,
    action: impl FnOnce(&AppsState) -> Result<serde_json::Value, ApiError> + Send + 'static,
) -> Response {
    let result = tokio::task::spawn_blocking(move || {
        // Serialize with app deletion and other edits, including the count and rename checks.
        let _configuration = state.config_operations.blocking_lock();
        action(&state)
    })
    .await
    .unwrap_or_else(|_| Err(ApiError::new("skill_io", "Cannot access the skill files")));
    skill_response(result)
}

fn skill_response(result: Result<serde_json::Value, ApiError>) -> Response {
    match result {
        Ok(value) => json_response(StatusCode::OK, value),
        Err(e) => err_response(
            match e.code {
                "app_not_found"
                | "skill_missing"
                | "memory_missing"
                | "market_app_missing"
                | "market_source_missing" => StatusCode::NOT_FOUND,
                "market_id_taken"
                | "market_source_limit"
                | "market_preview_expired"
                | "market_changed"
                | "market_id_changed" => StatusCode::CONFLICT,
                "market_unreachable" => StatusCode::BAD_GATEWAY,
                "market_storage" => StatusCode::INTERNAL_SERVER_ERROR,
                "market_too_large" => StatusCode::PAYLOAD_TOO_LARGE,
                "skill_exists" | "skill_limit" | "memory_exists" | "memory_limit"
                | "habit_limit" | "market_mismatch" => StatusCode::CONFLICT,
                "skill_io" | "memory_io" | "internal" => StatusCode::INTERNAL_SERVER_ERROR,
                "skill_size" => StatusCode::PAYLOAD_TOO_LARGE,
                _ => StatusCode::BAD_REQUEST,
            },
            e,
        ),
    }
}

async fn skill_operation(
    state: Arc<AppsState>,
    id: String,
    action: impl FnOnce(&SkillStore, &ManagedApp) -> Result<serde_json::Value, ApiError>
        + Send
        + 'static,
) -> Response {
    with_skill_lock(state, move |state| {
        let app = state.store.get(&id)?;
        if app.app_type != AppType::DesktopApp {
            return Err(ApiError::new(
                "skill_desktop_only",
                "Only desktop apps support skills",
            ));
        }
        action(&state.skills, &app)
    })
    .await
}

async fn list_skills(State(state): State<Arc<AppsState>>, Path(id): Path<String>) -> Response {
    let sources = state.market.clone();
    skill_operation(state, id, move |store, app| {
        let skills = store.list(&app.id)?;
        let snapshot = sources.snapshot().ok();
        let market =
            if let Some((source, package)) = snapshot.as_ref().and_then(|m| m.matching(app)) {
                let names: Vec<_> = skills.iter().map(|entry| entry.name.clone()).collect();
                let missing: Vec<_> = package.missing(&names).collect();
                let mut offer = json!({
                    "source": package.source,
                    "id": package.manifest.id,
                    "missing": missing.len(),
                });
                if let Some(digest) = &package.digest {
                    offer["digest"] = json!(digest);
                    offer["source_name"] = json!(source.name);
                    offer["skills"] = json!(missing);
                }
                Some(offer)
            } else {
                None
            };
        Ok(json!({"skills": skills, "market": market}))
    })
    .await
}

async fn save_skill(
    State(state): State<Arc<AppsState>>,
    Path((id, name)): Path<(String, String)>,
    headers: axum::http::HeaderMap,
    body: Body,
) -> Response {
    let Ok(bytes) = axum::body::to_bytes(body, skills::MAX_BYTES).await else {
        return err_response(StatusCode::PAYLOAD_TOO_LARGE, skills::too_large());
    };
    // Add uses the name from YAML, even for quoted or multiline scalars.
    // Never overwrite an existing skill when the user meant to add one.
    let create = headers
        .get(header::IF_NONE_MATCH)
        .is_some_and(|value| value == "*");
    skill_operation(state, id, move |store, app| {
        let raw = std::str::from_utf8(&bytes)
            .map_err(|_| ApiError::new("skill_utf8", "Use a UTF-8 text file"))?;
        Ok(json!({"name": store.save(&app.id, &name, raw, create)?}))
    })
    .await
}

async fn delete_skill(
    State(state): State<Arc<AppsState>>,
    Path((id, name)): Path<(String, String)>,
) -> Response {
    skill_operation(state, id, move |store, app| {
        store.delete(&app.id, &name)?;
        Ok(json!({"ok": true}))
    })
    .await
}

async fn memory_operation(
    state: Arc<AppsState>,
    id: String,
    action: impl FnOnce(&AppsState, &str) -> Result<serde_json::Value, ApiError> + Send + 'static,
) -> Response {
    let result = tokio::task::spawn_blocking(move || {
        let _configuration = state.config_operations.blocking_lock();
        let app = state.store.get(&id)?;
        if app.app_type != AppType::DesktopApp {
            return Err(ApiError::new(
                "memory_desktop_only",
                "Only desktop apps support memories",
            ));
        }
        action(&state, &app.id)
    })
    .await
    .unwrap_or_else(|_| Err(memory_io()));
    let mut response = skill_response(result);
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    response
}

async fn list_memories(State(state): State<Arc<AppsState>>, Path(id): Path<String>) -> Response {
    memory_operation(state, id, |state, app| {
        let entries = match state.memory_store(false)? {
            Some(store) => store.memories(Some(app))?,
            None => Vec::new(),
        };
        Ok(json!({"memories": entries}))
    })
    .await
}

#[derive(serde::Deserialize)]
struct MemoryInput {
    #[serde(default)]
    name: String,
    value: String,
}

type MemoryBody = Result<axum::Json<MemoryInput>, axum::extract::rejection::JsonRejection>;

async fn create_memory(
    State(state): State<Arc<AppsState>>,
    Path(id): Path<String>,
    body: MemoryBody,
) -> Response {
    save_memory(state, id, None, body).await
}

async fn update_memory(
    State(state): State<Arc<AppsState>>,
    Path((id, entry)): Path<(String, String)>,
    body: MemoryBody,
) -> Response {
    save_memory(state, id, Some(entry), body).await
}

async fn save_memory(
    state: Arc<AppsState>,
    id: String,
    entry: Option<String>,
    body: MemoryBody,
) -> Response {
    memory_operation(state, id, move |state, app| {
        let axum::Json(input) = body.map_err(|_| {
            ApiError::new(
                "memory_invalid",
                "Provide a memory value and optional name as JSON",
            )
        })?;
        let store = state.memory_store(true)?.ok_or_else(memory_io)?;
        let saved = store.save_memory(app, entry.as_deref(), &input.name, &input.value)?;
        Ok(json!(saved))
    })
    .await
}

async fn delete_memory(
    State(state): State<Arc<AppsState>>,
    Path((id, entry)): Path<(String, String)>,
) -> Response {
    memory_operation(state, id, move |state, app| {
        let store = state.memory_store(true)?.ok_or_else(memory_io)?;
        store.delete_memory(app, Some(&entry))?;
        Ok(json!({"ok": true}))
    })
    .await
}

async fn installed_apps(Query(query): Query<HashMap<String, String>>) -> Response {
    let chinese = query.get("lang").is_some_and(|lang| lang == "zh");
    tokio::task::spawn_blocking(move || {
        json_response(
            StatusCode::OK,
            json!({ "apps": super::installed::list(chinese) }),
        )
    })
    .await
    .unwrap_or_else(|e| err_response(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
}

fn parse_desktop_launch(
    value: Option<&serde_json::Value>,
) -> Result<Option<super::compat::LaunchOptions>, ApiError> {
    value
        .map(|v| {
            serde_json::from_value(v.clone()).map_err(|_| {
                ApiError::new(
                    "desktop_launch_invalid",
                    "Invalid Electron compatibility or sandbox setting",
                )
            })
        })
        .transpose()
}

fn parse_independent_runtime(body: &serde_json::Value) -> Result<Option<bool>, ApiError> {
    body.get("independent_runtime")
        .map(|value| {
            value.as_bool().ok_or_else(|| {
                ApiError::new(
                    "independent_runtime_invalid",
                    "Independent runtime must be a boolean",
                )
            })
        })
        .transpose()
}

fn desktop_draft(state: &AppsState, body: &serde_json::Value) -> Result<ManagedApp, ApiError> {
    let mut app = if let Some(id) = body.get("id").and_then(|v| v.as_str()) {
        state.store.get(id)?
    } else {
        ManagedApp {
            id: creation_id(body, AppType::DesktopApp)?,
            name: "Chrome".into(),
            name_revision: 0,
            app_type: AppType::DesktopApp,
            autostart: false,
            url: None,
            launch_command: None,
            launch_env_vars: None,
            launch_cwd: None,
            launch_wait_timeout_secs: None,
            exec_command: None,
            env_vars: None,
            desktop_launch: Default::default(),
            independent_runtime: true,
            market: None,
            web: None,
            chrome: None,
            proxy_url: None,
            cli_binary_path: None,
            cli_env_vars: None,
            created_at: String::new(),
            sort_order: 0,
        }
    };
    if app.app_type != AppType::DesktopApp {
        return Err(ApiError::new(
            "desktop_preset_invalid",
            "Only desktop applications have desktop presets",
        ));
    }
    if body.get("env_vars").is_some() {
        app.env_vars = parse_env_vars(body.get("env_vars"));
    }
    Ok(app)
}

async fn desktop_presets(State(state): State<Arc<AppsState>>) -> Response {
    desktop_presets_for_app(State(state), axum::Json(json!({}))).await
}

async fn desktop_presets_for_app(
    State(state): State<Arc<AppsState>>,
    axum::Json(body): axum::Json<serde_json::Value>,
) -> Response {
    let app = match desktop_draft(&state, &body) {
        Ok(app) => app,
        Err(error) => return err_response(StatusCode::BAD_REQUEST, error),
    };
    let (chrome, webkit) = detect_browsers(app).await;
    json_response(
        StatusCode::OK,
        json!({"presets": [
            {"id": "custom", "name": "Custom command"},
            {"id": "chrome", "name": "Chrome", "installation": chrome},
            {"id": "web", "name": "Web app", "engine": "webkitgtk",
                "installation": {"status": webkit}},
        ]}),
    )
}

async fn detect_browsers(app: ManagedApp) -> (Option<super::chrome::Installation>, &'static str) {
    let (chrome, webkit) = tokio::join!(
        tokio::task::spawn_blocking(move || super::chrome::installation_for_app(&app)),
        tokio::task::spawn_blocking(super::desktop::webkit_status),
    );
    (chrome.ok(), webkit.unwrap_or("unknown"))
}

async fn chrome_preview(
    State(state): State<Arc<AppsState>>,
    axum::Json(body): axum::Json<serde_json::Value>,
) -> Response {
    let preview = || -> Result<serde_json::Value, ApiError> {
        let mut app = desktop_draft(&state, &body)?;
        super::chrome::apply_input(&mut app, &body)?;
        if !super::chrome::generated(&app) {
            return Err(ApiError::new(
                "chrome_config_invalid",
                "Preview requires generated Chrome configuration",
            ));
        }
        let peers = state.store.list()?;
        let _lock = super::chrome::configuration_lock(&app, &peers)?;
        Ok(json!({"id": app.id, "exec_command": app.exec_command,
            "chrome_config": app.chrome, "chrome_effective": super::chrome::resolve(&app)?}))
    };
    match preview() {
        Ok(data) => json_response(StatusCode::OK, data),
        Err(error) => err_response(StatusCode::BAD_REQUEST, error),
    }
}

async fn get_launch_info(State(state): State<Arc<AppsState>>, Path(id): Path<String>) -> Response {
    match state.store.get(&id) {
        Ok(app) if app.app_type == AppType::DesktopApp => {
            let report = tokio::task::spawn_blocking(move || super::compat::read_report(&id))
                .await
                .ok()
                .flatten();
            json_response(StatusCode::OK, json!({"launch_info": report}))
        }
        Ok(_) => err_response(
            StatusCode::BAD_REQUEST,
            "Only desktop apps have launch details",
        ),
        Err(error) => err_response(StatusCode::NOT_FOUND, error),
    }
}

async fn launch_context() -> axum::Json<serde_json::Value> {
    axum::Json(json!({
        "identity": super::launch::identity(),
        "session_type": "wayland",
        "cross_user_supported": false,
    }))
}

fn json_response(status: StatusCode, body: serde_json::Value) -> Response {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .unwrap()
}

fn err_response(status: StatusCode, error: impl Into<ApiError>) -> Response {
    json_response(status, error.into().body())
}

fn parse_env_vars(value: Option<&serde_json::Value>) -> Option<HashMap<String, String>> {
    value.and_then(|v| v.as_object()).and_then(|obj| {
        let vars: HashMap<String, String> = obj
            .iter()
            .filter_map(|(key, value)| {
                value
                    .as_str()
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .map(|value| (key.trim().to_string(), value.to_string()))
            })
            .filter(|(key, _)| !key.is_empty())
            .collect();
        if vars.is_empty() {
            None
        } else {
            Some(vars)
        }
    })
}

fn parse_optional_string(value: Option<&serde_json::Value>) -> Option<String> {
    value
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

pub fn cli_install_status(app: &ManagedApp) -> (bool, &'static str, Option<String>) {
    if app.app_type != AppType::CliApp {
        return (false, "not_cli", None);
    }
    let Some(path) = app
        .cli_binary_path
        .as_deref()
        .map(str::trim)
        .filter(|p| !p.is_empty())
    else {
        return (
            false,
            "missing_path",
            Some("missing binary path".to_string()),
        );
    };
    let path = std::path::Path::new(path);
    if !path.is_absolute() {
        return (
            false,
            "invalid_path",
            Some("binary path must be absolute".to_string()),
        );
    }
    let metadata = match std::fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return (
                false,
                "missing",
                Some("binary path does not exist".to_string()),
            );
        }
        Err(err) => return (false, "invalid_path", Some(err.to_string())),
    };
    if !metadata.is_file() {
        return (
            false,
            "not_file",
            Some("binary path is not a regular file".to_string()),
        );
    }
    if metadata.permissions().mode() & 0o111 == 0 {
        return (
            false,
            "not_executable",
            Some("binary path is not executable".to_string()),
        );
    }
    (true, "installed", None)
}

fn app_json(
    state: &AppsState,
    app: &ManagedApp,
    status: &str,
    pid: Option<u32>,
    data_bytes: u64,
) -> serde_json::Value {
    let mut obj = json!({
        "id": app.id,
        "name": app.name,
        "name_revision": app.name_revision,
        "can_rename": app.id != BUILTIN_MIAO_ID,
        "app_type": app.app_type.as_str(),
        "autostart": app.autostart,
        "status": status,
        "pid": pid,
        "data_size_bytes": data_bytes,
        "data_size_human": datadir::size_human(data_bytes),
        "created_at": app.created_at,
        "sort_order": app.sort_order,
    });

    if app.chrome.is_some() {
        // Lets the console render the selective clear dialog without
        // hardcoding the built-in Chrome id.
        obj["can_clear_data"] = json!(super::chrome::generated(app));
        obj["can_full_reset"] = json!(
            super::chrome::generated(app)
                && super::chrome::resolve(app)
                    .is_ok_and(|c| c.profile_dir.starts_with(&c.app_root)
                        && c.crash_dir.starts_with(&c.app_root))
        );
        if super::chrome::generated(app) {
            obj["clear_categories"] = json!(datadir::ClearCategory::ALL
                .iter()
                .map(|category| category.as_str())
                .collect::<Vec<_>>());
        }
    }
    if app.webkit_url().is_some() {
        obj["can_clear_data"] = json!(true);
        obj["icon_version"] = json!(app.web.as_ref().and_then(|c| c.icon_version()));
    }
    if app.is_browser() {
        obj["proxy_url"] = json!(app.proxy_url);
        obj["proxy_configurable"] = json!(true);
    }

    if app.id == BUILTIN_MIAO_ID {
        obj["autostart"] = json!(state.proxy_panel.autostart(app.autostart));
        let proxy = state.proxy_panel.status();
        let command = state.proxy_panel.launch_command();
        let launch_command = std::iter::once(command.get_program())
            .chain(command.get_args())
            .map(|arg| shell_quote(&arg.to_string_lossy()))
            .collect::<Vec<_>>()
            .join(" ");
        // Show only explicit overrides, never the inherited process environment.
        let launch_env: std::collections::BTreeMap<_, _> = command
            .get_envs()
            .filter_map(|(key, value)| {
                value.map(|value| {
                    (
                        key.to_string_lossy().into_owned(),
                        value.to_string_lossy().into_owned(),
                    )
                })
            })
            .collect();
        obj["launch_command"] = json!(launch_command);
        obj["launch_env_vars"] = json!(launch_env);
        obj["launch_cwd"] = json!(command.get_current_dir());
        obj["launch_wait_timeout_secs"] = json!(MIAO_START_TIMEOUT_SECS);
        obj["url"] = json!(proxy.url);
        obj["status"] = json!(if proxy.running {
            "running"
        } else if proxy.desired_running {
            "crashed"
        } else {
            "stopped"
        });
        obj["pid"] = json!(proxy.pid);
        obj["builtin"] = json!(true);
        obj["managed_by"] = json!("ivnc");
        obj["panel_url"] = json!("/proxy/");
        obj["enabled"] = json!(proxy.enabled);
        obj["ready"] = json!(proxy.ready);
        obj["error"] = json!(proxy.error);
        obj["can_delete"] = json!(false);
        obj["can_clear_data"] = json!(false);
        return obj;
    }

    match app.app_type {
        AppType::RemoteApp => {
            if let Ok(target) = state.remote.target(&app.id) {
                obj["url"] = json!(target.share_url());
                obj["remote"] = json!(target);
            }
            let (remote_state, remote_detail) = state.remote_state(&app.id);
            obj["started"] = json!(state.remote_started(&app.id));
            obj["remote_state"] = json!(remote_state);
            obj["remote_detail"] = json!(remote_detail.as_ref().map_or("", |e| &e.message));
            obj["remote_detail_code"] = json!(remote_detail.as_ref().map(|e| e.code));
            obj["remote_detail_params"] = json!(remote_detail
                .as_ref()
                .map(|e| &e.params)
                .filter(|p| !p.is_empty()));
            // Plain HTTP is only accepted on private networks; the list marks it.
            obj["remote_plaintext"] = json!(obj["url"]
                .as_str()
                .is_some_and(|url| url.starts_with("http://")));
            obj["can_clear_data"] = json!(false);
        }
        AppType::BackgroundApp => {
            obj["url"] = json!(app.url);
            obj["launch_error"] = json!(state.service.failure(&app.id).map(|e| e.body()));
            obj["launch_command"] = json!(app.launch_command);
            obj["launch_env_vars"] = json!(app.launch_env_vars);
            obj["launch_cwd"] = json!(app.launch_cwd);
            obj["launch_wait_timeout_secs"] = json!(app.launch_wait_timeout_secs);
        }
        AppType::DesktopApp => {
            obj["exec_command"] = json!(app.exec_command);
            obj["env_vars"] = json!(app.env_vars);
            obj["desktop_launch"] = json!(app.desktop_launch);
            obj["independent_runtime"] = json!(app.independent_runtime);
            obj["desktop_preset"] = json!(app.desktop_preset());
            if app.url.is_some() {
                obj["web_engine"] = json!(if app.chrome.is_some() {
                    "chrome"
                } else {
                    "webkitgtk"
                });
            }
            obj["url"] = json!(app.url);
            obj["chrome_config"] = json!(app.chrome);
            if super::chrome::generated(app) {
                obj["chrome_effective"] = json!(super::chrome::resolve(app).ok());
            }
            obj["launch_error"] = json!(state.process.failure(&app.id).map(|e| e.body()));
            // A running process is not proof of a mapped application window.
            // Worker status describes its session; it has a different compositor.
            obj["window_ready"] = json!(state.process.window_ready(&app.id));
            let enabled = state
                .remote
                .policy(&app.id)
                .map(|p| p.enabled)
                .unwrap_or(false);
            obj["sharing"] = json!({
                "enabled": enabled,
                "restart_required": state.restart_required(app, enabled),
            });
        }
        AppType::CliApp => {
            let (installed, install_status, install_error) = cli_install_status(app);
            obj["cli_binary_path"] = json!(app.cli_binary_path);
            obj["cli_env_vars"] = json!(app.cli_env_vars);
            obj["installed"] = json!(installed);
            obj["install_status"] = json!(install_status);
            obj["install_error"] = json!(install_error);
        }
    }

    obj
}

async fn list_apps(State(state): State<Arc<AppsState>>) -> Response {
    match state.store.list_ordered() {
        Ok(listed) => {
            let items: Vec<_> = listed
                .apps
                .iter()
                .map(|app| {
                    let st = state.app_status(app);
                    let pid = state.app_pid(app);
                    let size = datadir::durable_size(app);
                    app_json(&state, app, &format!("{:?}", st).to_lowercase(), pid, size)
                })
                .collect();
            json_response(
                StatusCode::OK,
                json!({"apps": items, "order_revision": listed.order.order_revision}),
            )
        }
        Err(e) => err_response(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

async fn get_order(State(state): State<Arc<AppsState>>) -> Response {
    match state.store.order() {
        Ok(order) => json_response(StatusCode::OK, json!(order)),
        Err(e) => err_response(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ReorderRequest {
    ordered_ids: Vec<String>,
    base_revision: u64,
}

async fn reorder_apps(
    State(state): State<Arc<AppsState>>,
    body: Result<axum::Json<ReorderRequest>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let Ok(axum::Json(body)) = body else {
        return err_response(
            StatusCode::BAD_REQUEST,
            ApiError::new(
                "app_order_invalid",
                "Expected ordered_ids and base_revision",
            ),
        );
    };
    match state.store.reorder(&body.ordered_ids, body.base_revision) {
        Ok(order) => {
            state.refresh_stream_apps();
            json_response(StatusCode::OK, json!(order))
        }
        Err(e) => {
            let status = match e.code {
                "app_order_invalid" => StatusCode::BAD_REQUEST,
                "app_order_conflict" => StatusCode::CONFLICT,
                _ => StatusCode::INTERNAL_SERVER_ERROR,
            };
            err_response(status, e)
        }
    }
}

fn name_error(error: ApiError) -> Response {
    let status = match error.code {
        "app_name_required"
        | "app_name_invalid"
        | "app_name_too_long"
        | "chrome_path_invalid"
        | "chrome_proxy_invalid"
        | "chrome_port_invalid" => StatusCode::BAD_REQUEST,
        "app_name_exists"
        | "app_name_conflict"
        | "chrome_directory_conflict"
        | "chrome_port_conflict" => StatusCode::CONFLICT,
        "app_not_found" => StatusCode::NOT_FOUND,
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    };
    err_response(status, error)
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct RenameRequest {
    name: String,
    base_revision: u64,
}

async fn rename_app(
    State(state): State<Arc<AppsState>>,
    Path(id): Path<String>,
    body: Result<axum::Json<RenameRequest>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let _configuration = state.config_operations.lock().await;
    if id == BUILTIN_MIAO_ID {
        return err_response(
            StatusCode::FORBIDDEN,
            ApiError::new("miao_read_only", "Miao application settings are read-only"),
        );
    }
    let Ok(axum::Json(body)) = body else {
        return name_error(ApiError::new(
            "app_name_invalid",
            "Expected name and base_revision",
        ));
    };
    match state.store.rename(&id, &body.name, body.base_revision) {
        Ok(app) => {
            if let Ok(current) = state.store.get(&id) {
                if current.is_browser() {
                    if let Err(error) = state.write_desktop_entry(&current) {
                        log::warn!("Could not refresh renamed browser desktop entry: {error}");
                    }
                }
            }
            state.refresh_stream_apps();
            json_response(StatusCode::OK, json!(app))
        }
        Err(e) => name_error(e),
    }
}

// A desktop creation can be reconciled by its ID when the HTTP response is lost.
// Reusing the ID never updates an existing application.
fn creation_id(body: &serde_json::Value, app_type: AppType) -> Result<String, ApiError> {
    match body.get("creation_id") {
        None => Ok(uuid::Uuid::new_v4().to_string()),
        Some(value) => value
            .as_str()
            .and_then(|s| {
                uuid::Uuid::parse_str(s)
                    .ok()
                    .filter(|id| id.to_string() == s)
            })
            .filter(|id| app_type == AppType::DesktopApp && id.get_version_num() == 4)
            .map(|id| id.to_string())
            .ok_or_else(|| {
                ApiError::new(
                    "app_creation_invalid",
                    "Invalid desktop creation identifier",
                )
            }),
    }
}

async fn add_app(
    State(state): State<Arc<AppsState>>,
    axum::extract::Json(body): axum::extract::Json<serde_json::Value>,
) -> Response {
    create_app(state, body, None).await
}

async fn create_app(
    state: Arc<AppsState>,
    body: serde_json::Value,
    package: Option<&super::market::Package>,
) -> Response {
    let _configuration = state.config_operations.lock().await;
    let mut name = match body.get("name").and_then(|v| v.as_str()) {
        Some(n) if !n.trim().is_empty() => n.to_string(),
        _ if body["app_type"] == "remote" => String::new(),
        _ => {
            return err_response(
                StatusCode::BAD_REQUEST,
                ApiError::new("app_name_required", "missing name"),
            )
        }
    };

    let app_type_str = body
        .get("app_type")
        .and_then(|v| v.as_str())
        .unwrap_or("background");
    let app_type = match AppType::from_str(app_type_str) {
        Some(t) => t,
        None => {
            return err_response(
                StatusCode::BAD_REQUEST,
                ApiError::new("app_type_invalid", "Invalid application type"),
            )
        }
    };
    let id = match creation_id(&body, app_type) {
        Ok(id) => id,
        Err(e) => return err_response(StatusCode::BAD_REQUEST, e),
    };
    if body.get("creation_id").is_some() {
        match state.store.get_optional(&id) {
            Ok(Some(_)) => {
                return err_response(
                    StatusCode::CONFLICT,
                    ApiError::new(
                        "app_creation_exists",
                        "This application was already created",
                    ),
                )
            }
            Ok(None) => {}
            Err(e) => return err_response(StatusCode::INTERNAL_SERVER_ERROR, e),
        }
    }
    if package.is_some() {
        // Keep the name search and insert under the same configuration lock.
        let names: HashSet<_> = match state.store.list() {
            Ok(apps) => apps.into_iter().map(|app| app.name).collect(),
            Err(e) => return err_response(StatusCode::INTERNAL_SERVER_ERROR, e),
        };
        let base = name.clone();
        let mut suffix = 2;
        while names.contains(&name) {
            name = format!("{base} {suffix}");
            suffix += 1;
        }
    }
    let remote_target = if app_type == AppType::RemoteApp {
        match crate::remote::gateway::connect_target(&body, &state.remote.node_id).await {
            Ok(target) => Some(target),
            Err(e) => return err_response(StatusCode::BAD_REQUEST, e),
        }
    } else {
        None
    };

    if name.is_empty() {
        if let Some((target, _)) = &remote_target {
            name = target.name.clone();
        }
    }
    name = match validate_app_name(&name) {
        Ok(name) => name,
        Err(e) => return name_error(e),
    };

    let (
        url,
        launch_command,
        launch_env_vars,
        launch_cwd,
        launch_wait_timeout_secs,
        env_vars,
        cli_binary_path,
        cli_env_vars,
    ) = match app_type {
        AppType::RemoteApp => (None, None, None, None, None, None, None, None),
        AppType::BackgroundApp => {
            let url = parse_optional_string(body.get("url"));
            let launch_command = match body
                .get("launch_command")
                .and_then(|v| v.as_str())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
            {
                Some(cmd) => Some(cmd),
                None => {
                    return err_response(
                        StatusCode::BAD_REQUEST,
                        ApiError::new(
                            "launch_command_required",
                            "missing launch_command for background",
                        ),
                    )
                }
            };
            let launch_env_vars = parse_env_vars(body.get("launch_env_vars"));
            let launch_cwd = body
                .get("launch_cwd")
                .and_then(|v| v.as_str())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            let launch_wait_timeout_secs = body
                .get("launch_wait_timeout_secs")
                .and_then(|v| v.as_u64())
                .filter(|secs| *secs > 0);
            (
                url,
                launch_command,
                launch_env_vars,
                launch_cwd,
                launch_wait_timeout_secs,
                None,
                None,
                None,
            )
        }
        // apply_input resolves the command, URL and proxy together for both
        // creation and updates, including URLs pasted into a custom command.
        AppType::DesktopApp => (
            None,
            None,
            None,
            None,
            None,
            parse_env_vars(body.get("env_vars")),
            None,
            None,
        ),
        AppType::CliApp => {
            let cli_binary_path = match body.get("cli_binary_path").and_then(|v| v.as_str()) {
                Some(path) if !path.trim().is_empty() => Some(path.trim().to_string()),
                _ => {
                    return err_response(
                        StatusCode::BAD_REQUEST,
                        ApiError::new("cli_binary_path_required", "missing cli_binary_path"),
                    )
                }
            };
            let cli_env_vars = parse_env_vars(body.get("cli_env_vars"));
            (
                None,
                None,
                None,
                None,
                None,
                None,
                cli_binary_path,
                cli_env_vars,
            )
        }
    };
    let autostart = body
        .get("autostart")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
        && app_type != AppType::CliApp;

    let desktop_launch = if app_type == AppType::DesktopApp {
        match parse_desktop_launch(body.get("desktop_launch")) {
            Ok(options) => options.unwrap_or_default(),
            Err(error) => return err_response(StatusCode::BAD_REQUEST, error),
        }
    } else {
        Default::default()
    };
    // Desktop apps always run independently. A supplied boolean is accepted and
    // ignored so older consoles can still save; a non-boolean remains invalid.
    let independent_runtime = if app_type == AppType::DesktopApp {
        match parse_independent_runtime(&body) {
            Ok(_) => true,
            Err(error) => return err_response(StatusCode::BAD_REQUEST, error),
        }
    } else {
        false
    };
    let mut app = ManagedApp {
        id,
        name,
        app_type,
        autostart,
        url,
        launch_command,
        launch_env_vars,
        launch_cwd,
        launch_wait_timeout_secs,
        exec_command: None,
        env_vars,
        desktop_launch,
        independent_runtime,
        market: package.map(super::market::Package::origin),
        web: None,
        chrome: None,
        proxy_url: None,
        cli_binary_path,
        cli_env_vars,
        created_at: chrono_now(),
        sort_order: 0,
        name_revision: 0,
    };

    if app_type == AppType::DesktopApp {
        if let Err(error) = super::desktop::apply_input(&mut app, &body) {
            return err_response(StatusCode::BAD_REQUEST, error);
        }
    }
    // Publish all skills before the row can be seen by readers (including AI).
    let skills = package.map(|p| p.skills.as_slice()).unwrap_or_default();
    if !skills.is_empty() {
        let documents = skills.iter().map(|s| (s.name.as_str(), s.raw.as_str()));
        if let Err(e) = state.skills.install(&app.id, documents) {
            return err_response(StatusCode::INTERNAL_SERVER_ERROR, e);
        }
    }
    let rollback_skills = || {
        if !skills.is_empty() {
            if let Err(e) = state.skills.delete_app(&app.id) {
                log::warn!("Could not roll back skills for {}: {e}", app.id);
            }
        }
    };
    if let Err(e) = state.store.add(&app) {
        rollback_skills();
        return err_response(StatusCode::CONFLICT, e);
    }

    if let Some((target, token)) = remote_target {
        if let Err(e) = state.remote.save_target(&app.id, &target) {
            let _ = state.store.delete(&app.id);
            state.refresh_stream_apps();
            return err_response(StatusCode::INTERNAL_SERVER_ERROR, e);
        }
        state.remote_health.remember_token(&app.id, token);
    }
    if app.app_type == AppType::DesktopApp {
        if let Err(e) = state.write_desktop_entry(&app) {
            rollback_skills();
            if let Err(delete_err) = state.store.delete(&app.id) {
                log::warn!(
                    "Failed to roll back app {} after desktop entry error: {}",
                    app.id,
                    delete_err
                );
            }
            state.refresh_stream_apps();
            return err_response(StatusCode::INTERNAL_SERVER_ERROR, e);
        }
    }

    state.refresh_stream_apps();
    let app = state.store.get(&app.id).unwrap_or(app);
    let status = state.app_status(&app);
    let pid = state.app_pid(&app);
    let size = datadir::durable_size(&app);
    json_response(
        StatusCode::CREATED,
        json!({"ok": true, "app": app_json(&state, &app, &format!("{:?}", status).to_lowercase(), pid, size)}),
    )
}

async fn app_icon(State(state): State<Arc<AppsState>>, Path(id): Path<String>) -> Response {
    let Some(icon) = state
        .store
        .get(&id)
        .ok()
        .and_then(|app| app.web?.icon_bytes())
    else {
        return Response::builder()
            .status(StatusCode::NOT_FOUND)
            .body(Body::empty())
            .unwrap();
    };
    Response::builder()
        .header(header::CONTENT_TYPE, "image/png")
        .header(header::CACHE_CONTROL, "private, no-cache")
        .header("X-Content-Type-Options", "nosniff")
        .body(Body::from(icon))
        .unwrap()
}

async fn get_app(State(state): State<Arc<AppsState>>, Path(id): Path<String>) -> Response {
    match state.store.get(&id) {
        Ok(app) => {
            let st = state.app_status(&app);
            let pid = state.app_pid(&app);
            let size = datadir::durable_size(&app);
            let mut detail = app_json(&state, &app, &format!("{:?}", st).to_lowercase(), pid, size);
            detail["market"] = json!(app.market);
            if app.webkit_url().is_some() {
                detail["web_config"] = json!(app.web);
            }
            json_response(StatusCode::OK, detail)
        }
        Err(e) => err_response(StatusCode::NOT_FOUND, e),
    }
}

async fn update_app(
    State(state): State<Arc<AppsState>>,
    Path(id): Path<String>,
    axum::extract::Json(body): axum::extract::Json<serde_json::Value>,
) -> Response {
    let _configuration = state.config_operations.lock().await;
    let mut app = match state.store.get(&id) {
        Ok(a) => a,
        Err(e) => return err_response(StatusCode::NOT_FOUND, e),
    };

    if id == BUILTIN_MIAO_ID {
        return err_response(
            StatusCode::FORBIDDEN,
            ApiError::new(
                "miao_read_only",
                "Miao application settings are read-only; configure startup through the iVnc CLI",
            ),
        );
    }

    let previous_desktop = (app.app_type == AppType::DesktopApp).then(|| app.clone());
    let rename = if app.app_type == AppType::RemoteApp && body.get("name").is_some() {
        let Some(name) = body["name"].as_str() else {
            return name_error(ApiError::new("app_name_invalid", "Expected a string name"));
        };
        let name = match validate_app_name(name) {
            Ok(name) => name,
            Err(e) => return name_error(e),
        };
        let revision = match body.get("name_revision") {
            Some(value) => match value.as_u64() {
                Some(revision) => revision,
                None => {
                    return name_error(ApiError::new("app_name_invalid", "Expected name_revision"))
                }
            },
            // Older clients are protected against changes during this request.
            None => app.name_revision,
        };
        if revision != app.name_revision {
            return name_error(
                ApiError::new(
                    "app_name_conflict",
                    "Application name changed; review and retry",
                )
                .param("name", app.name.clone())
                .param("name_revision", app.name_revision),
            );
        }
        Some((name, revision))
    } else {
        None
    };
    match app.app_type {
        AppType::RemoteApp => {
            if body["password"].as_str().is_some_and(|s| !s.is_empty()) {
                match crate::remote::gateway::connect_target(&body, &state.remote.node_id).await {
                    Ok((target, token)) => {
                        if let Err(e) = state.remote.save_target(&app.id, &target) {
                            return err_response(StatusCode::INTERNAL_SERVER_ERROR, e);
                        }
                        state.revoke_views(&app.id, crate::remote::media::StopReason::Closed);
                        state.remote_health.forget(&app.id);
                        state.remote_health.remember_token(&app.id, token);
                        state.wake.notify_one();
                    }
                    Err(e) => return err_response(StatusCode::BAD_REQUEST, e),
                }
            } else if let Some(url) = body["url"].as_str() {
                let old = state.remote.target(&app.id).ok();
                if old.as_ref().map(|t| t.share_url()).as_deref() != Some(url.trim()) {
                    return err_response(
                        StatusCode::BAD_REQUEST,
                        ApiError::new(
                            "remote_password_for_url",
                            "Enter the password when changing the remote address",
                        ),
                    );
                }
            }
        }
        AppType::BackgroundApp => {
            if body.get("url").is_some() {
                app.url = parse_optional_string(body.get("url"));
            }
            if let Some(command) = body
                .get("launch_command")
                .and_then(|v| v.as_str())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
            {
                app.launch_command = Some(command);
            }
            app.launch_env_vars = parse_env_vars(body.get("launch_env_vars"));
            app.launch_cwd = body
                .get("launch_cwd")
                .and_then(|v| v.as_str())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            app.launch_wait_timeout_secs = body
                .get("launch_wait_timeout_secs")
                .and_then(|v| v.as_u64())
                .filter(|secs| *secs > 0);
            if !service_process::has_launch_command(&app) {
                return err_response(
                    StatusCode::BAD_REQUEST,
                    ApiError::new(
                        "launch_command_required",
                        "missing launch_command for background",
                    ),
                );
            }
        }
        AppType::DesktopApp => {
            if let Some(value) = body.get("env_vars") {
                app.env_vars = parse_env_vars(Some(value));
            }
            match parse_independent_runtime(&body) {
                Ok(_) => app.independent_runtime = true,
                Err(error) => return err_response(StatusCode::BAD_REQUEST, error),
            }
            match parse_desktop_launch(body.get("desktop_launch")) {
                Ok(Some(options)) => app.desktop_launch = options,
                Ok(None) => {}
                Err(error) => return err_response(StatusCode::BAD_REQUEST, error),
            }
            if let Err(error) = super::desktop::apply_input(&mut app, &body) {
                return err_response(StatusCode::BAD_REQUEST, error);
            }
        }

        AppType::CliApp => {
            if let Some(path) = body.get("cli_binary_path").and_then(|v| v.as_str()) {
                let path = path.trim();
                if path.is_empty() {
                    return err_response(
                        StatusCode::BAD_REQUEST,
                        ApiError::new("cli_binary_path_required", "missing cli_binary_path"),
                    );
                }
                app.cli_binary_path = Some(path.to_string());
            }
            app.cli_env_vars = parse_env_vars(body.get("cli_env_vars"));
        }
    }

    if let Some(autostart) = body.get("autostart").and_then(|v| v.as_bool()) {
        app.autostart = app.app_type != AppType::CliApp && autostart;
    }

    let mut writing_entry = false;
    if let Err(e) = state.store.update_with_entry(
        &app,
        rename
            .as_ref()
            .map(|(name, revision)| (name.as_str(), *revision)),
        || {
            if previous_desktop.is_some() {
                writing_entry = true;
                state.write_desktop_entry(&app)?;
            }
            Ok(())
        },
    ) {
        // The script and its settings are separate atomic writes. Restore any
        // that already succeeded, including when the final SQL commit failed.
        if let Some(previous) = previous_desktop.filter(|_| writing_entry) {
            if let Err(error) = state.write_desktop_entry(&previous) {
                log::warn!("Could not restore desktop entry for {id}: {error}");
            } else if let Err(error) =
                desktop_entry::retire_switched_entry(&app, &previous, state.desktop_entry_base())
            {
                log::warn!("Could not remove failed desktop entry for {id}: {error}");
            }
        }
        return name_error(e);
    }
    if let Some(previous) = previous_desktop {
        if let Err(error) =
            desktop_entry::retire_switched_entry(&previous, &app, state.desktop_entry_base())
        {
            log::warn!("Could not retire the previous desktop entry for {id}: {error}");
        }
    }
    // Tabs show the name.
    state.refresh_stream_apps();
    let current = state.store.get(&id).unwrap_or(app);
    let mut saved =
        json!({"ok": true, "id": id, "name": current.name, "name_revision": current.name_revision});
    if current.app_type == AppType::DesktopApp {
        let sharing = state.remote.policy(&id).is_ok_and(|p| p.enabled);
        saved["restart_required"] = json!(state.restart_required(&current, sharing));
        saved["independent_runtime"] = json!(current.independent_runtime);
    }
    json_response(StatusCode::OK, saved)
}

async fn delete_app(State(state): State<Arc<AppsState>>, Path(id): Path<String>) -> Response {
    let _configuration = state.config_operations.lock().await;
    if id == BUILTIN_MIAO_ID {
        return err_response(
            StatusCode::FORBIDDEN,
            ApiError::new(
                "miao_not_deletable",
                "Built-in Miao cannot be deleted; disable autostart instead",
            ),
        );
    }
    let mut memories = None;
    // Clean up data directory before removing from store
    if let Ok(app) = state.store.get(&id) {
        if let Err(error) = state.stop_app_processes(&app).await {
            if error.code != "app_not_running" {
                return err_response(StatusCode::CONFLICT, error);
            }
        }
        if let Err(error) = state.process.while_stopped(&id, || {
            let _resources = if app.chrome.is_some() {
                Some(super::chrome::managed_root_lock(&app)?)
            } else {
                None
            };
            if app.app_type == AppType::DesktopApp {
                memories = state.memory_store(false)?;
            }
            state.skills.delete_app(&app.id)?;
            let root = datadir::app_root(&app);
            if root.exists() {
                std::fs::remove_dir_all(root).map_err(|e| e.to_string())?;
            }
            if app.is_browser() {
                let _ = std::fs::remove_file(
                    crate::paths::applications_dir().join(format!("ivnc-{}.desktop", app.id)),
                );
            }
            Ok(())
        }) {
            return err_response(StatusCode::CONFLICT, error);
        }
        if crate::remote::valid_id(&app.id) {
            let _ = std::fs::remove_dir_all(state.process.runtime_dir(&app.id));
        }
    }
    state.revoke_views(&id, crate::remote::media::StopReason::Stopped);
    state.remote_health.forget(&id);
    let _ = state.remote.delete(&id);
    // Keep the app ID reserved until its memories are gone.
    let result = state.store.delete_with(&id, || {
        if let Some(store) = memories {
            store.app_deleted(&id)?;
        }
        Ok(())
    });
    state.refresh_stream_apps();
    match result {
        Ok(()) => json_response(StatusCode::OK, json!({"ok": true})),
        Err(e) if matches!(e.code, "memory_io" | "schedule_io") => {
            err_response(StatusCode::INTERNAL_SERVER_ERROR, e)
        }
        Err(e) => err_response(StatusCode::NOT_FOUND, e),
    }
}

async fn start_app(State(state): State<Arc<AppsState>>, Path(id): Path<String>) -> Response {
    match state.start_app(&id, |_| Ok(())).await {
        Ok((pid, _)) => json_response(StatusCode::OK, json!({"ok": true, "pid": pid})),
        Err((status, error)) => err_response(status, error),
    }
}

async fn stop_app(State(state): State<Arc<AppsState>>, Path(id): Path<String>) -> Response {
    let _configuration = state.config_operations.lock().await;
    let app = match state.store.get(&id) {
        Ok(a) => a,
        Err(e) => return err_response(StatusCode::NOT_FOUND, e),
    };

    match state.stop_app_processes(&app).await {
        Ok(()) => json_response(StatusCode::OK, json!({"ok": true})),
        Err(e) => err_response(StatusCode::BAD_REQUEST, e.or("app_stop_failed")),
    }
}

async fn restart_app(State(state): State<Arc<AppsState>>, Path(id): Path<String>) -> Response {
    let _configuration = state.config_operations.lock().await;
    if id == BUILTIN_MIAO_ID && !state.proxy_panel.status().enabled {
        return err_response(
            StatusCode::FORBIDDEN,
            ApiError::new("proxy_disabled", "Proxy disabled by administrator"),
        );
    }
    let app = match state.store.get(&id) {
        Ok(a) => a,
        Err(e) => return err_response(StatusCode::NOT_FOUND, e),
    };

    match state.restart_app_processes(&app).await {
        Ok(pid) => json_response(StatusCode::OK, json!({"ok": true, "pid": pid})),
        Err(e) => err_response(StatusCode::INTERNAL_SERVER_ERROR, e.or("app_start_failed")),
    }
}

async fn data_size(State(state): State<Arc<AppsState>>, Path(id): Path<String>) -> Response {
    let app = match state.store.get(&id) {
        Ok(a) => a,
        Err(e) => return err_response(StatusCode::NOT_FOUND, e),
    };
    let dir = datadir::app_root(&app);
    let bytes = datadir::durable_size(&app);
    json_response(
        StatusCode::OK,
        json!({
            "data_dir": dir.display().to_string(),
            "size_bytes": bytes,
            "size_human": datadir::size_human(bytes),
        }),
    )
}

#[derive(Debug, Default, serde::Deserialize)]
struct ClearDataRequest {
    /// Chrome only: selected data categories. Absent means the default set
    /// (everything except extensions and site storage).
    #[serde(default)]
    categories: Option<Vec<String>>,
    /// Chrome only: remove the whole profile and sidecar data.
    #[serde(default)]
    full_reset: bool,
}

fn clear_selection(body: Option<ClearDataRequest>) -> Result<datadir::ClearSelection, ApiError> {
    let body = body.unwrap_or_default();
    if body.full_reset {
        return Ok(datadir::ClearSelection {
            categories: Vec::new(),
            full_reset: true,
        });
    }
    let Some(names) = body.categories else {
        return Ok(datadir::ClearSelection::default_chrome());
    };
    let mut categories = Vec::with_capacity(names.len());
    for name in names {
        categories.push(datadir::ClearCategory::parse(&name).ok_or_else(|| {
            ApiError::new(
                "invalid_clear_category",
                format!("Unknown clear category: {name}"),
            )
        })?);
    }
    if categories.is_empty() {
        return Err(ApiError::new(
            "no_clear_category",
            "At least one clear category is required",
        ));
    }
    Ok(datadir::ClearSelection {
        categories,
        full_reset: false,
    })
}

async fn clear_data(
    State(state): State<Arc<AppsState>>,
    Path(id): Path<String>,
    body: Option<axum::Json<ClearDataRequest>>,
) -> Response {
    let _configuration = state.config_operations.lock().await;
    if id == BUILTIN_MIAO_ID {
        return err_response(
            StatusCode::FORBIDDEN,
            ApiError::new(
                "miao_data_not_clearable",
                "Miao data is shared persistent proxy configuration and cannot be cleared here",
            ),
        );
    }
    let app = match state.store.get(&id) {
        Ok(a) => a,
        Err(e) => return err_response(StatusCode::NOT_FOUND, e),
    };
    if app.app_type == AppType::RemoteApp {
        return err_response(
            StatusCode::BAD_REQUEST,
            ApiError::new(
                "remote_data_not_clearable",
                "Remote application data is managed on its source instance",
            ),
        );
    }
    let selection = match clear_selection(body.map(|body| body.0)) {
        Ok(selection) => selection,
        Err(e) => return err_response(StatusCode::BAD_REQUEST, e),
    };
    if app.chrome.is_some() {
        if !super::chrome::generated(&app) {
            return err_response(
                StatusCode::BAD_REQUEST,
                ApiError::new(
                    "chrome_manual_cleanup",
                    "Chrome data cleanup is unavailable in manual command mode",
                ),
            );
        }
        if selection.full_reset
            && super::chrome::resolve(&app).is_ok_and(|c| {
                !c.profile_dir.starts_with(&c.app_root) || !c.crash_dir.starts_with(&c.app_root)
            })
        {
            return err_response(
                StatusCode::BAD_REQUEST,
                ApiError::new(
                    "chrome_external_full_reset",
                    "Use category cleanup for external Chrome directories",
                ),
            );
        }
    }
    if let Err(error) = state.stop_app_processes(&app).await {
        if error.code != "app_not_running" {
            return err_response(StatusCode::CONFLICT, error.or("app_stop_failed"));
        }
    }
    let result = state.process.while_stopped(&id, || {
        let current = state.store.get(&id)?;
        let before = datadir::durable_size(&current);
        datadir::clear(&current, &selection)?;
        Ok(before.saturating_sub(datadir::durable_size(&current)))
    });
    match result {
        Ok(freed) => json_response(
            StatusCode::OK,
            json!({
                "ok": true,
                "categories": selection.categories.iter().map(|c| c.as_str()).collect::<Vec<_>>(),
                "full_reset": selection.full_reset,
                "freed_bytes": freed,
                "freed_human": datadir::size_human(freed),
            }),
        ),
        Err(e) => {
            let status = match e.code {
                "chrome_profile_busy" | "chrome_directory_conflict" => StatusCode::CONFLICT,
                "chrome_path_invalid"
                | "chrome_manual_cleanup"
                | "chrome_directory_unmanaged"
                | "chrome_external_full_reset" => StatusCode::BAD_REQUEST,
                _ => StatusCode::INTERNAL_SERVER_ERROR,
            };
            err_response(status, e)
        }
    }
}

async fn get_logs(State(state): State<Arc<AppsState>>, Path(id): Path<String>) -> Response {
    // Verify app exists
    let app = match state.store.get(&id) {
        Ok(app) => app,
        Err(e) => return err_response(StatusCode::NOT_FOUND, e),
    };
    if id == BUILTIN_MIAO_ID {
        let path = state.proxy_panel.log_path();
        return json_response(
            StatusCode::OK,
            json!({"logs":crate::proxy_panel::read_log_tail(&path, 200), "path":path}),
        );
    }
    json_response(
        StatusCode::OK,
        log_body(&state, &app, &native::log_path(&id)),
    )
}

fn log_body(state: &AppsState, app: &ManagedApp, log_file: &std::path::Path) -> serde_json::Value {
    let id = &app.id;
    let mut app_content = super::launch::read_tail(log_file).unwrap_or_else(|| {
        if app.app_type == AppType::DesktopApp {
            String::new()
        } else {
            "(no app logs yet)".into()
        }
    });
    let mut body = json!({"path": log_file});
    if app.app_type == AppType::DesktopApp {
        if let Some(runtime) =
            super::launch::read_tail(&state.process.runtime_dir(id).join("runtime.log"))
        {
            body["runtime_logs"] = json!(last_lines(&runtime));
        }
        if !super::launch::has_output(&app_content) {
            body["has_output"] = json!(false);
            body["launch_error"] = json!(state.process.failure(id).map(|e| e.body()));
        }
    } else if let Some(service_content) =
        super::launch::read_tail(&service_process::service_log_path(id))
    {
        app_content =
            format!("== service.log ==\n{service_content}\n\n== app.log ==\n{app_content}");
    }
    body["logs"] = json!(last_lines(&app_content));
    body
}

fn last_lines(content: &str) -> String {
    let mut lines: Vec<_> = super::launch::shown(content).rev().take(200).collect();
    lines.reverse();
    lines.join("\n")
}

fn chrono_now() -> String {
    // UTC timestamp without chrono dependency
    let d = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let secs = d.as_secs();
    let days = secs / 86400;
    let time_secs = secs % 86400;
    let h = time_secs / 3600;
    let m = (time_secs % 3600) / 60;
    let s = time_secs % 60;
    // Days since 1970-01-01
    let (y, mo, day) = days_to_ymd(days);
    format!("{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z", y, mo, day, h, m, s)
}

fn days_to_ymd(mut days: u64) -> (u64, u64, u64) {
    let mut y = 1970;
    loop {
        let dy = if y % 4 == 0 && (y % 100 != 0 || y % 400 == 0) {
            366
        } else {
            365
        };
        if days < dy {
            break;
        }
        days -= dy;
        y += 1;
    }
    let leap = y % 4 == 0 && (y % 100 != 0 || y % 400 == 0);
    let mdays = [
        31,
        if leap { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    let mut mo = 0;
    for (i, &md) in mdays.iter().enumerate() {
        if days < md {
            mo = i + 1;
            break;
        }
        days -= md;
    }
    (y, mo as u64, days + 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_creation_ids_are_optional_canonical_v4_uuids() {
        let id = "a47d022a-191a-4833-9212-70e92bff314c";
        assert_eq!(
            creation_id(&json!({"creation_id": id}), AppType::DesktopApp).unwrap(),
            id
        );
        assert!(
            uuid::Uuid::parse_str(&creation_id(&json!({}), AppType::DesktopApp).unwrap()).is_ok()
        );
        for value in [
            json!(null),
            json!(17),
            json!("bad/id"),
            json!(uuid::Uuid::nil().to_string()),
            json!(id.to_uppercase()),
        ] {
            assert_eq!(
                creation_id(&json!({"creation_id": value}), AppType::DesktopApp)
                    .unwrap_err()
                    .code,
                "app_creation_invalid"
            );
        }
        for kind in [AppType::BackgroundApp, AppType::CliApp, AppType::RemoteApp] {
            assert!(creation_id(&json!({"creation_id": id}), kind).is_err());
            assert!(creation_id(&json!({}), kind).is_ok());
        }
    }

    #[tokio::test]
    async fn desktop_creation_replay_never_overwrites_an_existing_app() {
        let state = state(None, None);
        let id = uuid::Uuid::new_v4().to_string();
        let app = ManagedApp::for_test(&id, AppType::DesktopApp);
        state.store.add(&app).unwrap();
        let before = state.store.list().unwrap().len();
        let response = add_app(State(state.clone()), axum::Json(json!({
            "creation_id": id, "name": "A different name", "app_type": "desktop", "exec_command": "different-command"
        }))).await;
        assert_eq!(response.status(), StatusCode::CONFLICT);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&body).unwrap()["code"],
            "app_creation_exists"
        );
        let saved = state.store.get(&id).unwrap();
        assert_eq!(saved.name, app.name);
        assert_eq!(saved.exec_command, app.exec_command);
        assert_eq!(state.store.list().unwrap().len(), before);
    }

    #[tokio::test]
    async fn desktop_options_validate_and_legacy_updates_preserve_them() {
        let state = state(None, None);
        let mut app = ManagedApp::for_test("launch-options", AppType::DesktopApp);
        app.env_vars = Some(HashMap::from([("APP_FIXTURE".into(), "keep".into())]));
        state.store.add(&app).unwrap();
        let update =
            |body| update_app(State(state.clone()), Path(app.id.clone()), axum::Json(body));
        assert_eq!(
            update(json!({"desktop_launch":{"compatibility":"raw","sandbox":"preserve"},"independent_runtime":true}))
                .await
                .status(),
            StatusCode::OK
        );
        assert_eq!(
            update(json!({"exec_command":"new-command","autostart":true}))
                .await
                .status(),
            StatusCode::OK
        );
        let current = state.store.get(&app.id).unwrap();
        assert!(current.independent_runtime);
        assert_eq!(current.env_vars, app.env_vars);
        assert_eq!(
            update(json!({"independent_runtime": false})).await.status(),
            StatusCode::OK
        );
        assert!(state.store.get(&app.id).unwrap().independent_runtime);
        assert_eq!(
            update(json!({"independent_runtime":"yes"})).await.status(),
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            current.desktop_launch.compatibility,
            super::super::compat::Compatibility::Raw
        );
        assert_eq!(
            current.desktop_launch.sandbox,
            super::super::compat::Sandbox::Preserve
        );
        for options in [
            json!({"compatibility":"typo"}),
            json!({"sandbox":false}),
            json!({"unknown":true}),
            json!(null),
        ] {
            assert_eq!(
                update(json!({"desktop_launch":options,"exec_command":"must-not-save"}))
                    .await
                    .status(),
                StatusCode::BAD_REQUEST
            );
            assert_eq!(
                state.store.get(&app.id).unwrap().exec_command.as_deref(),
                Some("new-command")
            );
        }
        let response = get_launch_info(State(state), Path("missing".into())).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn new_desktop_apps_run_independently_even_when_the_field_is_omitted_or_false() {
        let state = state(None, None);
        for (name, body) in [
            (
                "omitted",
                json!({"name": "Omitted", "app_type": "desktop", "exec_command": "true"}),
            ),
            (
                "disabled",
                json!({"name": "Disabled", "app_type": "desktop", "exec_command": "true", "independent_runtime": false}),
            ),
        ] {
            let response = add_app(State(state.clone()), axum::Json(body)).await;
            assert_eq!(response.status(), StatusCode::CREATED, "{name}");
            let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap();
            let saved: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(saved["app"]["independent_runtime"], true, "{name}");
        }
        let response = add_app(
            State(state),
            axum::Json(json!({"name": "Invalid", "app_type": "desktop", "exec_command": "true", "independent_runtime": "yes"})),
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }

    fn state(
        proxy_ip: Option<std::net::IpAddr>,
        autostart_override: Option<bool>,
    ) -> Arc<AppsState> {
        AppsState::for_test(proxy_ip, autostart_override)
    }

    #[test]
    fn clear_selection_defaults_to_everything_except_extensions() {
        let selection = clear_selection(None).unwrap();
        assert!(!selection.full_reset);
        assert_eq!(
            selection.categories.len(),
            datadir::ClearCategory::ALL.len() - 2
        );
        assert!(!selection
            .categories
            .contains(&datadir::ClearCategory::Extensions));
        assert!(!selection
            .categories
            .contains(&datadir::ClearCategory::SiteStorage));

        let selection = clear_selection(Some(ClearDataRequest {
            categories: None,
            full_reset: true,
        }))
        .unwrap();
        assert!(selection.full_reset);

        let selection = clear_selection(Some(ClearDataRequest {
            categories: Some(vec!["cache".into(), "site_storage".into()]),
            full_reset: false,
        }))
        .unwrap();
        assert_eq!(selection.categories.len(), 2);
        assert!(selection
            .categories
            .contains(&datadir::ClearCategory::SiteStorage));

        for body in [
            ClearDataRequest {
                categories: Some(vec!["cache".into(), "typo".into()]),
                full_reset: false,
            },
            ClearDataRequest {
                categories: Some(vec![]),
                full_reset: false,
            },
        ] {
            assert!(clear_selection(Some(body)).is_err());
        }
    }

    #[test]
    fn chrome_json_advertises_clear_categories() {
        let state = state(None, None);
        ensure_builtin_chrome(&state.store).unwrap();
        let app = state.store.get("builtin-chrome").unwrap();
        let json = app_json(&state, &app, "stopped", None, 0);
        let categories = json["clear_categories"].as_array().unwrap();
        assert_eq!(categories.len(), datadir::ClearCategory::ALL.len());
        assert!(categories.iter().any(|c| c == "extensions"));
    }

    #[tokio::test]
    async fn chrome_autostart_edits_survive_registration_and_command_refresh() {
        let state = state(None, None);
        ensure_builtin_chrome(&state.store).unwrap();
        for autostart in [true, false] {
            let response = update_app(
                State(state.clone()),
                Path("builtin-chrome".into()),
                axum::Json(json!({"autostart": autostart, "env_vars": {"LANG": "zh_CN.UTF-8"}})),
            )
            .await;
            assert_eq!(response.status(), StatusCode::OK);
            let before = state.store.get("builtin-chrome").unwrap();
            ensure_builtin_chrome(&state.store).unwrap();
            let after = state.store.get("builtin-chrome").unwrap();
            assert_eq!(after.autostart, autostart);
            assert_eq!(after.env_vars, before.env_vars);
            assert_eq!(after.exec_command, before.exec_command);
        }
    }

    #[test]
    fn builtin_initialization_removes_agent_browser_and_keeps_user_cli_apps() {
        let store = AppStore::in_memory();
        let mut builtin = ManagedApp::for_test("builtin-agent-browser", AppType::CliApp);
        builtin.name = "agent-browser".into();
        builtin.cli_binary_path = Some("/usr/local/bin/agent-browser".into());
        store.add(&builtin).unwrap();
        let mut user = ManagedApp::for_test("user-agent-browser", AppType::CliApp);
        user.name = "my-agent-browser".into();
        user.cli_binary_path = Some("/usr/local/bin/agent-browser".into());
        store.add(&user).unwrap();

        remove_builtin_agent_browser_cli(&store).unwrap();

        assert!(store
            .get_optional("builtin-agent-browser")
            .unwrap()
            .is_none());
        assert_eq!(store.get("user-agent-browser").unwrap().name, user.name);
        remove_builtin_agent_browser_cli(&store).unwrap();
        assert!(store
            .get_optional("builtin-agent-browser")
            .unwrap()
            .is_none());
    }

    #[test]
    fn chrome_legacy_type_migration_preserves_autostart() {
        let store = AppStore::in_memory();
        let mut legacy = ManagedApp::for_test("builtin-chrome", AppType::BackgroundApp);
        legacy.name = "Chrome".into();
        legacy.autostart = true;
        legacy.launch_command = Some("legacy launcher".into());
        store.add(&legacy).unwrap();
        ensure_builtin_chrome(&store).unwrap();
        let app = store.get("builtin-chrome").unwrap();
        assert_eq!(app.app_type, AppType::DesktopApp);
        assert!(app.autostart);
        assert!(super::super::chrome::generated(&app));
        assert!(app.launch_command.is_none());
    }

    #[test]
    fn chrome_registration_keeps_unavailable_saved_profiles_repairable() {
        let state = state(None, None);
        ensure_builtin_chrome(&state.store).unwrap();
        let mut app = state.store.get("builtin-chrome").unwrap();
        let external = state.test_entries.join("external-profile");
        std::fs::create_dir_all(&external).unwrap();
        app.chrome.as_mut().unwrap().profile_dir = Some(external.to_string_lossy().into_owned());
        super::super::chrome::refresh_command(&mut app).unwrap();
        state.store.update(&app).unwrap();
        std::fs::remove_dir(&external).unwrap();
        std::fs::write(&external, b"profile is temporarily unavailable").unwrap();
        ensure_builtin_chrome(&state.store).unwrap();
        let after = state.store.get("builtin-chrome").unwrap();
        assert_eq!(after.chrome, app.chrome);
        assert_eq!(after.exec_command, app.exec_command);
        assert!(super::super::chrome::generated(&after));
        std::fs::remove_dir_all(&state.test_entries).unwrap();
    }

    #[test]
    fn builtin_initialization_does_not_steal_a_saved_debug_port() {
        let state = state(None, None);
        let mut other =
            ManagedApp::for_test(&uuid::Uuid::new_v4().to_string(), AppType::DesktopApp);
        other.chrome = Some(super::super::chrome::ChromeConfig {
            debug_port: Some(chrome_devtools_port()),
            ..Default::default()
        });
        super::super::chrome::refresh_command(&mut other).unwrap();
        state.store.add(&other).unwrap();
        ensure_builtin_chrome(&state.store).unwrap();
        let builtin = state.store.get("builtin-chrome").unwrap();
        assert!(super::super::chrome::generated(&builtin));
        assert_eq!(builtin.chrome.as_ref().unwrap().debug_port, None);
        assert_eq!(state.store.get(&other.id).unwrap().chrome, other.chrome);
        ensure_builtin_chrome(&state.store).unwrap();
        assert_eq!(
            state.store.get("builtin-chrome").unwrap().chrome,
            builtin.chrome
        );
    }

    #[test]
    fn chrome_command_injects_proxy_only_when_configured() {
        let plain = builtin_chrome_command(None).unwrap();
        assert!(!plain.contains("--proxy-server"));
        assert!(plain.contains("exec google-chrome"));

        let with_proxy = builtin_chrome_command(Some("socks5://127.0.0.1:1080")).unwrap();
        assert!(with_proxy.contains("--proxy-server='socks5://127.0.0.1:1080'"));
        assert!(!with_proxy.contains("chrome-proxy"));
        assert!(!with_proxy.contains("IVNC_PROXY_PANEL_ENABLED"));

        // The URL must be shell-quoted so it cannot inject extra commands:
        // the embedded single quote is escaped, keeping the whole value quoted.
        let injection = builtin_chrome_command(Some("socks5://x' ; touch /tmp/pwned #")).unwrap();
        assert!(injection.contains("--proxy-server='socks5://x'\\'' ; touch /tmp/pwned #'"));
    }

    #[test]
    fn chrome_migration_preserves_known_directories_and_arbitrary_manual_commands() {
        let store = AppStore::in_memory();
        let mut legacy = ManagedApp::for_test("builtin-chrome", AppType::DesktopApp);
        legacy.name = "My browser".into();
        legacy.autostart = true;
        legacy.proxy_url = Some("socks5://localhost:1080".into());
        legacy.exec_command = Some(builtin_chrome_command(legacy.proxy_url.as_deref()).unwrap());
        store.add(&legacy).unwrap();
        ensure_builtin_chrome(&store).unwrap();
        let generated = store.get("builtin-chrome").unwrap();
        assert!(super::super::chrome::generated(&generated));
        assert_eq!(
            generated.chrome.as_ref().unwrap().profile_dir,
            Some(
                crate::paths::chrome_profile()
                    .to_string_lossy()
                    .into_owned()
            )
        );
        assert_eq!(generated.proxy_url, legacy.proxy_url);
        assert_eq!(generated.autostart, legacy.autostart);
        assert_eq!(generated.name, legacy.name);
        assert!(!generated.exec_command.as_ref().unwrap().contains("rm -f"));
        let manual = "source '/my/profile'; exec custom-chrome --custom\n# preserved  \n";
        let mut manual_app = generated;
        manual_app.chrome = None;
        manual_app.exec_command = Some(manual.into());
        store.update(&manual_app).unwrap();
        ensure_builtin_chrome(&store).unwrap();
        ensure_builtin_chrome(&store).unwrap();
        let after = store.get("builtin-chrome").unwrap();
        assert_eq!(
            after.chrome.as_ref().unwrap().mode,
            super::super::chrome::CommandMode::Manual
        );
        assert_eq!(after.exec_command.as_deref(), Some(manual));
    }

    #[tokio::test]
    async fn web_settings_are_rolled_back_when_the_launcher_cannot_be_written() {
        let state = state(None, None);
        let id = uuid::Uuid::new_v4().to_string();
        let draft = json!({
            "creation_id":id, "name":"Inbox", "app_type":"desktop",
            "url":"https://example.org", "web_config":{"user_agent":"old"}
        });
        assert_eq!(
            add_app(State(state.clone()), axum::Json(draft))
                .await
                .status(),
            StatusCode::CREATED
        );
        let root = state.test_entries.join(&id);
        let settings = root.join("web-settings.json");
        let old = std::fs::read(&settings).unwrap();
        // Fail between the settings write and the script rename, even as root.
        let script = root.join("launch-web.sh");
        std::fs::remove_file(&script).unwrap();
        std::fs::create_dir(&script).unwrap();
        let edit = json!({"web_config":{"user_agent":"new"}});
        let response = update_app(State(state.clone()), Path(id.clone()), axum::Json(edit)).await;
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(
            state
                .store
                .get(&id)
                .unwrap()
                .web
                .unwrap()
                .user_agent
                .as_deref(),
            Some("old")
        );
        assert_eq!(std::fs::read(&settings).unwrap(), old);
    }

    #[tokio::test]
    async fn web_desktop_preset_defaults_to_webkit_and_keeps_engine_across_edits() {
        let state = state(None, None);
        let id = uuid::Uuid::new_v4().to_string();
        let url = "https://example.org/inbox?x=1&y=2#messages";
        let draft = json!({
            "creation_id":id, "name":"Inbox", "app_type":"desktop", "desktop_preset":"web",
            "url":url, "exec_command":"ignore-me", "proxy_url":"socks5://localhost:1080"
        });
        let response = add_app(State(state.clone()), axum::Json(draft)).await;
        assert_eq!(response.status(), StatusCode::CREATED);
        let app = state.store.get(&id).unwrap();
        let details = app_json(&state, &app, "stopped", None, 0);
        assert_eq!(details["app_type"], "desktop");
        assert_eq!(details["desktop_preset"], "web");
        assert_eq!(details["url"], url);
        assert_eq!(details["can_clear_data"], true);
        assert_eq!(details["independent_runtime"], true);
        let command = app.exec_command.as_deref().unwrap();
        assert_eq!(details["web_engine"], "webkitgtk");
        assert!(details["chrome_config"].is_null() && details["clear_categories"].is_null());
        assert_eq!(details["proxy_url"], "socks5://localhost:1080");
        assert!(command.contains(&format!("--web-app '{url}'")));
        assert!(!command.contains("google-chrome") && !command.contains("ignore-me"));
        let script = state.test_entries.join(&id).join("launch-web.sh");
        let content = std::fs::read_to_string(&script).unwrap();
        assert!(
            content.contains(command)
                && content.contains("IVNC_WEB_PROXY='socks5://localhost:1080'")
        );

        let update = |body| update_app(State(state.clone()), Path(id.clone()), axum::Json(body));
        for invalid in [
            json!({"url":null}),
            json!({"url":"file:///tmp/example"}),
            json!({"web_engine":"unknown"}),
            json!({"proxy_url":"invalid"}),
            json!({"chrome_config":{"mode":"manual"}, "exec_command":"ignore-me"}),
            json!({"desktop_preset":"custom"}),
        ] {
            assert_eq!(update(invalid).await.status(), StatusCode::BAD_REQUEST);
            assert_eq!(state.store.get(&id).unwrap().exec_command, app.exec_command);
        }
        assert_eq!(
            update(json!({"autostart":true})).await.status(),
            StatusCode::OK
        );
        assert_eq!(state.store.get(&id).unwrap().url, app.url);
        let next = "http://[::1]:8080/new";
        assert_eq!(update(json!({"url":next})).await.status(), StatusCode::OK);
        let edited = state.store.get(&id).unwrap();
        let changed = app_json(&state, &edited, "stopped", None, 0);
        assert_eq!(changed["url"], next);
        assert_eq!(changed["web_engine"], "webkitgtk");
        assert!(std::fs::read_to_string(&script).unwrap().contains(next));
        let chrome_script = state.test_entries.join(&id).join("launch-chrome.sh");
        assert_eq!(
            update(json!({"web_engine":"chrome"})).await.status(),
            StatusCode::OK
        );
        assert!(!script.exists() && chrome_script.exists());
        assert_eq!(update(json!({"url": url})).await.status(), StatusCode::OK);
        let chrome_web = state.store.get(&id).unwrap();
        assert_eq!(chrome_web.desktop_preset(), "web");
        assert!(chrome_web
            .exec_command
            .unwrap()
            .contains(&format!("--app='{url}'")));
        assert_eq!(
            update(json!({"desktop_preset":"chrome"})).await.status(),
            StatusCode::OK
        );
        let browser = state.store.get(&id).unwrap();
        assert!(browser.url.is_none());
        assert!(!browser.exec_command.unwrap().contains("--app="));
        assert_eq!(
            update(json!({"desktop_preset":"custom","exec_command":"example-app"}))
                .await
                .status(),
            StatusCode::OK
        );
        assert!(state.store.get(&id).unwrap().chrome.is_none());
        let shortcut = state.test_entries.join(format!("ivnc-{id}.desktop"));
        let custom = state.test_entries.join(format!("{id}.desktop"));
        assert!(!chrome_script.exists() && !shortcut.exists() && custom.exists());
        assert_eq!(
            update(json!({"exec_command":url})).await.status(),
            StatusCode::OK
        );
        assert_eq!(state.store.get(&id).unwrap().url.as_deref(), Some(url));
        assert!(script.exists() && shortcut.exists() && !custom.exists());
        std::fs::write(&shortcut, "modified").unwrap();
        assert_eq!(
            update(json!({"desktop_preset":"custom","exec_command":"example-app"}))
                .await
                .status(),
            StatusCode::OK
        );
        assert_eq!(std::fs::read_to_string(shortcut).unwrap(), "modified");
        assert!(script.exists());
    }

    #[tokio::test]
    async fn chrome_preview_is_side_effect_free_and_generated_input_is_not_executed() {
        let state = state(None, None);
        let id = uuid::Uuid::new_v4().to_string();
        let response = chrome_preview(
            State(state.clone()),
            axum::Json(json!({
                "creation_id": id, "desktop_preset":"chrome", "chrome_config":{},
                "exec_command":"touch /tmp/never-execute-a-preview"
            })),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let body: serde_json::Value = serde_json::from_slice(
            &axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        assert!(body["exec_command"]
            .as_str()
            .unwrap()
            .contains("exec google-chrome"));
        assert!(!crate::paths::app_dir(&id).exists());
        assert!(state.store.get_optional(&id).unwrap().is_none());
        for port in [json!(0), json!(65536), json!("invalid")] {
            let response = chrome_preview(State(state.clone()), axum::Json(json!({"creation_id":id,"desktop_preset":"chrome","chrome_config":{"debug_port":port}}))).await;
            assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        }
    }

    #[tokio::test]
    async fn builtin_empty_port_and_manual_commands_survive_save_and_registration() {
        let state = state(None, None);
        ensure_builtin_chrome(&state.store).unwrap();
        let update = |body| {
            update_app(
                State(state.clone()),
                Path("builtin-chrome".into()),
                axum::Json(body),
            )
        };
        let response =
            update(json!({"chrome_config":{"debug_port":null},"exec_command":"must-be-ignored"}))
                .await;
        assert_eq!(response.status(), StatusCode::OK);
        ensure_builtin_chrome(&state.store).unwrap();
        let app = state.store.get("builtin-chrome").unwrap();
        assert_eq!(app.chrome.as_ref().unwrap().debug_port, None);
        assert!(!app.exec_command.unwrap().contains("--remote-debugging"));
        let manual = "custom-browser --flag\n# exact command  \n";
        assert_eq!(update(json!({"chrome_config":{"mode":"manual"},"exec_command":manual,"proxy_url":"inactive"})).await.status(), StatusCode::OK);
        ensure_builtin_chrome(&state.store).unwrap();
        assert_eq!(
            state
                .store
                .get("builtin-chrome")
                .unwrap()
                .exec_command
                .as_deref(),
            Some(manual)
        );
    }

    #[test]
    fn chrome_proxy_url_survives_registration_command_refresh() {
        let state = state(None, None);
        ensure_builtin_chrome(&state.store).unwrap();
        let mut app = state.store.get("builtin-chrome").unwrap();
        app.proxy_url = Some("socks5://127.0.0.1:1080".into());
        super::super::chrome::refresh_command(&mut app).unwrap();
        state.store.update(&app).unwrap();
        ensure_builtin_chrome(&state.store).unwrap();
        let after = state.store.get("builtin-chrome").unwrap();
        assert_eq!(after.proxy_url, app.proxy_url);
        assert_eq!(after.exec_command, app.exec_command);
    }

    #[tokio::test]
    async fn chrome_update_persists_proxy_url_and_regenerates_command() {
        let state = state(None, None);
        let id = "builtin-chrome";
        ensure_builtin_chrome(&state.store).unwrap();
        let response = update_app(
            State(state.clone()),
            Path(id.to_string()),
            axum::Json(json!({"proxy_url": "socks5://127.0.0.1:1080"})),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let app = state.store.get(id).unwrap();
        assert_eq!(app.proxy_url.as_deref(), Some("socks5://127.0.0.1:1080"));
        assert_eq!(
            app.exec_command.as_deref(),
            Some(
                super::super::chrome::command(&app, &super::super::chrome::resolve(&app).unwrap())
                    .as_str()
            )
        );

        // Clearing the proxy removes the argument again.
        let response = update_app(
            State(state.clone()),
            Path(id.to_string()),
            axum::Json(json!({"proxy_url": null})),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let app = state.store.get(id).unwrap();
        assert_eq!(app.proxy_url, None);
        assert!(!app
            .exec_command
            .as_deref()
            .unwrap()
            .contains("--proxy-server"));
    }

    #[test]
    fn chrome_json_advertises_proxy_url_and_configurable_flag() {
        let state = state(None, None);
        ensure_builtin_chrome(&state.store).unwrap();
        let app = state.store.get("builtin-chrome").unwrap();
        let json = app_json(&state, &app, "stopped", None, 0);
        assert_eq!(json["proxy_url"], serde_json::Value::Null);
        assert_eq!(json["proxy_configurable"], true);
    }

    #[test]
    fn miao_registration_defaults_once_and_preserves_preference_and_name_collisions() {
        let store = AppStore::in_memory();
        ensure_builtin_miao(&store).unwrap();
        let mut app = store.get(BUILTIN_MIAO_ID).unwrap();
        assert!(app.autostart);
        assert_eq!(app.app_type, AppType::BackgroundApp);
        app.autostart = false;
        store.update(&app).unwrap();
        ensure_builtin_miao(&store).unwrap();
        assert!(!store.get(BUILTIN_MIAO_ID).unwrap().autostart);
        let other = AppStore::in_memory();
        app.id = "user-miao".into();
        other.add(&app).unwrap();
        ensure_builtin_miao(&other).unwrap();
        assert_eq!(other.list().unwrap().len(), 2);
        assert_ne!(other.get(BUILTIN_MIAO_ID).unwrap().name, "Miao");
    }

    #[tokio::test]
    async fn miao_api_rejects_all_configuration_edits() {
        let state = state(None, None);
        let id = || Path(BUILTIN_MIAO_ID.to_string());
        let update = |body| update_app(State(state.clone()), id(), axum::Json(body));
        for body in [
            json!({"launch_command":"false"}),
            json!({"app_type":"desktop"}),
            json!({"name":"Changed"}),
            json!({"env_vars":{"HOME":"/tmp"}}),
            json!({"autostart":false}),
            json!({"app_type":"background", "autostart":false}),
            json!({}),
        ] {
            assert_eq!(update(body).await.status(), StatusCode::FORBIDDEN);
        }
        ensure_builtin_miao(&state.store).unwrap();
        assert!(state.store.get(BUILTIN_MIAO_ID).unwrap().autostart);
        assert_eq!(
            delete_app(State(state.clone()), id()).await.status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            clear_data(State(state.clone()), id(), None).await.status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            start_app(State(state.clone()), id()).await.status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            restart_app(State(state.clone()), id()).await.status(),
            StatusCode::FORBIDDEN
        );
        state.start_builtin_apps().await.unwrap();
        assert!(!state.proxy_panel.status().desired_running);
        let app = state.store.get(BUILTIN_MIAO_ID).unwrap();
        let json = app_json(&state, &app, "stopped", None, 0);
        assert_eq!(json["panel_url"], "/proxy/");
        assert_eq!(json["can_delete"], false);
        assert_eq!(json["can_clear_data"], false);
        assert_eq!(json["enabled"], false);
    }

    #[test]
    fn miao_json_displays_effective_configuration_instead_of_stale_database_fields() {
        for ip in [None, Some("203.0.113.10"), Some("2001:db8::10")] {
            let state = state(ip.map(|ip| ip.parse().unwrap()), None);
            let mut app = state.store.get(BUILTIN_MIAO_ID).unwrap();
            app.launch_command = Some("obsolete-command".into());
            app.launch_cwd = Some("/obsolete-directory".into());
            app.launch_env_vars = Some(HashMap::from([("OLD_SECRET".into(), "hidden".into())]));
            app.launch_wait_timeout_secs = Some(999);
            app.url = Some("http://obsolete-url/".into());
            let json = app_json(&state, &app, "stopped", None, 0);
            let cwd = json["launch_cwd"].as_str().unwrap();
            let executable = format!("{cwd}/miao-rust-linux-amd64");
            let expected_command = match ip {
                Some(ip) => format!(
                    "{} --nopasswd --mode global --vps-host {}",
                    shell_quote(&executable),
                    shell_quote(ip)
                ),
                None => format!("{} --nopasswd", shell_quote(&executable)),
            };
            assert_eq!(json["launch_command"], expected_command);
            assert!(expected_command.starts_with('\''));
            assert!(expected_command.contains("'\\''"));
            assert_eq!(json["url"], "/proxy/");
            assert_eq!(json["launch_wait_timeout_secs"], 15);
            let env = json["launch_env_vars"].as_object().unwrap();
            assert_eq!(env.len(), 4);
            assert_eq!(env["MIAO_EMBEDDED"], "ivnc");
            assert_eq!(env["MIAO_PORT"], state.proxy_panel.port().to_string());
            assert_eq!(env["MIAO_RUNTIME_DIR"], format!("{cwd}/runtime"));
            assert!(env["HOME"].as_str().unwrap().ends_with("/home"));
        }
    }

    #[test]
    fn miao_autostart_cli_overrides_saved_preferences_without_writing_them() {
        for saved in [true, false] {
            for override_value in [None, Some(true), Some(false)] {
                let state = state(None, override_value);
                let mut app = state.store.get(BUILTIN_MIAO_ID).unwrap();
                app.autostart = saved;
                state.store.update(&app).unwrap();
                let json = app_json(&state, &app, "stopped", None, 0);
                assert_eq!(json["autostart"], override_value.unwrap_or(saved));
                assert_eq!(state.store.get(BUILTIN_MIAO_ID).unwrap().autostart, saved);
            }
        }
    }

    #[tokio::test]
    async fn notification_counts_reach_tabs_but_not_the_application_api() {
        use tokio::io::AsyncWriteExt;
        use tokio::time::{sleep, timeout, Duration};

        let state = state(None, None);
        let config = crate::config::Config::default();
        let shared = Arc::new(crate::web::SharedState::new(
            config.clone(),
            crate::config::ui::UiConfig::from_env(&config),
            tokio::sync::mpsc::unbounded_channel().0,
            Arc::new(crate::runtime_settings::RuntimeSettings::new(&config)),
            None,
            None,
        ));
        state.shared.set(Arc::downgrade(&shared)).unwrap();
        shared.set_apps_state(state.clone());
        let app = ManagedApp::for_test("chat", AppType::DesktopApp);
        state.store.add(&app).unwrap();
        state.process.testing_insert(&app.id, true);
        state.publish_stream_apps(OrderedApps::default());
        let mut worker =
            tokio::net::UnixStream::from_std(state.process.notifications.connect(&app.id).unwrap())
                .unwrap();
        let wait_count = async |count| {
            tokio::select! {
                _ = state.publish_unread() => unreachable!(),
                result = timeout(Duration::from_secs(1), async {
                    while shared.taskbar_apps().apps[0].unread != count {
                        sleep(Duration::from_millis(5)).await;
                    }
                }) => result.unwrap(),
            }
        };
        worker.write_all(b"{\"count\":3,\"closed\":[],\"latest\":{\"id\":3,\"title\":\"private-marker\",\"body\":\"\"}}\n").await.unwrap();
        wait_count(3).await;
        let tabs = crate::web::shared::taskbar_json(vec![], &shared.taskbar_apps(), None);
        assert!(tabs.contains("\"unread\":3"));
        assert!(!tabs.contains("private-marker"));
        let list = list_apps(State(state.clone())).await;
        let bytes = axum::body::to_bytes(list.into_body(), usize::MAX)
            .await
            .unwrap();
        let json = std::str::from_utf8(&bytes).unwrap();
        assert!(!json.contains("private-marker") && !json.contains("\"unread\""));
        let desktop =
            crate::web::notifications::Subscription::open(&shared, "one", "desktop").unwrap();
        desktop.control(r#"{"visible":["chat"]}"#);
        wait_count(0).await;
        state.process.stop(&app.id).unwrap();
    }

    #[tokio::test]
    async fn application_list_tracks_only_the_live_workers_windows() {
        use crate::remote::worker;
        use tokio::time::{sleep, timeout, Duration};

        let state = state(None, None);
        let app = ManagedApp::for_test("window-test", AppType::DesktopApp);
        state.store.add(&app).unwrap();
        let id = &app.id;
        let root = state.process.runtime_dir(id);
        std::fs::create_dir_all(&root).unwrap();
        state.process.testing_insert(id, true);
        let endpoint = json!({"supervisor": state.process.pid(id), "generation":"current", "port":1, "password":""});
        std::fs::write(root.join("endpoint.json"), endpoint.to_string()).unwrap();
        let listed = || async {
            let response = list_apps(State(state.clone())).await;
            let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap();
            let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            let row = body["apps"]
                .as_array()
                .unwrap()
                .iter()
                .find(|a| a["id"] == *id)
                .unwrap();
            assert_eq!(row["status"], "running");
            assert!(row["launch_error"].is_null());
            row["window_ready"].clone()
        };
        // No snapshot (older worker), then one left over from a previous launch.
        assert!(listed().await.is_null());
        std::fs::write(
            root.join("window.json"),
            r#"{"generation":"old","ready":true}"#,
        )
        .unwrap();
        assert!(listed().await.is_null());
        let tx = worker::window_updates(&tokio::runtime::Handle::current(), &root, "current");
        for ready in [false, true, false, true] {
            worker::update_windows(&tx, ready);
            timeout(Duration::from_secs(2), async {
                while state.process.window_ready(id) != Some(ready) {
                    sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .unwrap();
            assert_eq!(listed().await, ready);
            let changes = tx.subscribe();
            worker::update_windows(&tx, ready);
            assert!(!changes.has_changed().unwrap());
        }
        state.process.stop(id).unwrap();
        assert_eq!(state.process.window_ready(id), None);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn a_late_crash_reaches_the_list_before_and_after_collection() {
        let state = state(None, None);
        let app = ManagedApp::for_test("late", AppType::DesktopApp);
        state.store.add(&app).unwrap();
        let id = &app.id;
        let root = state.process.runtime_dir(id);
        std::fs::create_dir_all(&root).unwrap();
        // A supervisor exits with 1, but its application exited with 4.
        let child = std::process::Command::new("sh").current_dir(&root)
            .args(["-c", r#"sleep 5
                echo 'database is locked' >> app.log
                echo '{"generation":"current","window_seen":true,"status":1024}' > application-exit.json
                exit 1"#]).spawn().unwrap();
        let endpoint =
            json!({"supervisor": child.id(), "generation":"current", "port":1, "password":""});
        std::fs::write(root.join("endpoint.json"), endpoint.to_string()).unwrap();
        state.process.testing_insert_child(id, true, child);
        // Don't wait for an exit, a window or output on the successful path.
        let started = Instant::now();
        assert!(state.desktop_ready(id).unwrap());
        assert!(state.process.failure(id).is_none());
        assert!(started.elapsed() < std::time::Duration::from_millis(200));
        while state.process.in_worker(id).is_some() {
            assert!(started.elapsed() < std::time::Duration::from_secs(10));
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        for collected in [false, true] {
            if collected {
                state.process.watchdog_tick(&state.store);
            }
            let started = Instant::now();
            let error = state.desktop_ready(id).unwrap_err();
            assert!(started.elapsed() < std::time::Duration::from_millis(200));
            assert_eq!(error.code, "desktop_exit");
            assert_eq!(error.params["exit_code"], 4);
            assert_eq!(error.params["detail"], "database is locked");
            let response = list_apps(State(state.clone())).await;
            let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap();
            let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            let listed = body["apps"]
                .as_array()
                .unwrap()
                .iter()
                .find(|a| a["id"] == "late")
                .unwrap();
            assert_eq!(listed["launch_error"], error.body());
        }
        state.process.stop(id).unwrap();
        assert!(state.process.failure(id).is_none());
        assert_eq!(state.process.status(id), AppStatus::Stopped);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn continuous_output_and_harmless_display_warnings_do_not_block_start_or_stop() {
        let state = state(None, None);
        let app = ManagedApp::for_test("writer", AppType::DesktopApp);
        let id = &app.id;
        let root = state.process.runtime_dir(id);
        std::fs::create_dir_all(&root).unwrap();
        let log = root.join("app.log");
        for _ in 0..2 {
            let mut cmd = std::process::Command::new("sh");
            cmd.current_dir(&root).args(["-c",
                "while :; do head -c 65536 /dev/zero; echo 'cannot open display'; sleep .02; done >> app.log"]);
            native::configure_app_session(&mut cmd);
            let child = cmd.spawn().unwrap();
            let endpoint =
                json!({"supervisor": child.id(), "generation":"current", "port":1, "password":""});
            std::fs::write(root.join("endpoint.json"), endpoint.to_string()).unwrap();
            state.process.testing_insert_child(id, true, child);
            let started = Instant::now();
            let initial = std::fs::metadata(&log).map_or(0, |m| m.len());
            while std::fs::metadata(&log).map_or(0, |m| m.len()) < initial + 131072 {
                assert!(started.elapsed() < std::time::Duration::from_secs(5));
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            assert!(state.desktop_ready(id).unwrap());
            assert!(state.process.failure(id).is_none());
            assert!(log_body(&state, &app, &log)["logs"].as_str().unwrap().len() <= 65536);
            state.process.stop(id).unwrap();
            state.process.watchdog_tick(&state.store);
            assert!(state.process.failure(id).is_none());
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn early_closes_legacy_supervisors_and_shutdown_do_not_invent_failures() {
        let state = state(None, None);
        let id = "early";
        let root = state.process.runtime_dir(id);
        std::fs::create_dir_all(&root).unwrap();
        let ended = |program: &str, generation: &str, seen: bool| {
            let mut child = std::process::Command::new(program).spawn().unwrap();
            child.wait().unwrap();
            state.process.testing_insert_child(id, true, child);
            std::fs::write(
                root.join("application-exit.json"),
                json!({
                    "generation":generation,"window_seen":seen,"status":0
                })
                .to_string(),
            )
            .unwrap();
        };
        ended("true", "current", true);
        assert!(state.desktop_ready(id).unwrap());
        state.process.watchdog_tick(&state.store);
        assert!(state.process.failure(id).is_none());
        ended("true", "current", false);
        assert_eq!(
            state.desktop_ready(id).unwrap_err().code,
            "desktop_no_window"
        );
        state.process.watchdog_tick(&state.store);
        assert_eq!(state.process.failure(id).unwrap().code, "desktop_no_window");
        state.process.stop(id).unwrap();
        ended("false", "older", false);
        std::fs::write(
            root.join("failure.json"),
            r#"{"message":"older supervisor error"}"#,
        )
        .unwrap();
        assert_eq!(
            state.desktop_ready(id).unwrap_err().message,
            "older supervisor error"
        );
        state.process.stop(id).unwrap();
        ended("true", "current", false);
        state.begin_shutdown();
        state.process.watchdog_tick(&state.store);
        assert!(state.process.failure(id).is_none());
        state.process.stop(id).unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn log_response_bounds_both_streams_and_preserves_old_mixed_logs() {
        let state = state(None, None);
        let app = ManagedApp::for_test("logs", AppType::DesktopApp);
        let root = state.process.runtime_dir(&app.id);
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("app.log");
        let read = || log_body(&state, &app, &path);
        let mixed = "[INFO ivnc] old runtime\napplication";
        std::fs::write(&path, mixed).unwrap();
        assert_eq!(read(), json!({"logs":mixed, "path":path}));
        std::fs::write(root.join("runtime.log"), "PulseAudio\n".repeat(500)).unwrap();
        std::fs::write(&path, vec![0xff; 100_000]).unwrap();
        let body = read();
        assert_eq!(body["logs"].as_str().unwrap().chars().count(), 65536);
        assert_eq!(body["runtime_logs"].as_str().unwrap().lines().count(), 200);
        std::fs::write(
            &path,
            "bash: cannot set terminal process group (1): x\nbash: no job control in this shell\nhello",
        )
        .unwrap();
        assert_eq!(read()["logs"], "hello");
        std::fs::write(&path, "[iVnc] Starting application at 12:00\n").unwrap();
        state
            .process
            .record_failure(&app.id, ApiError::new("desktop_no_window", "silent"));
        assert_eq!(read()["has_output"], false);
        assert_eq!(read()["launch_error"]["code"], "desktop_no_window");
        std::fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink(root.join("runtime.log"), &path).unwrap();
        assert_eq!(read()["logs"], "");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn skills_api_codes_and_lifetime_follow_the_desktop_app() {
        use tower::Service;
        let state = state(None, None);
        let id = uuid::Uuid::new_v4().to_string();
        state
            .store
            .add(&ManagedApp::for_test(&id, AppType::DesktopApp))
            .unwrap();
        let mut cli = ManagedApp::for_test("cli", AppType::CliApp);
        cli.name = "CLI".into();
        state.store.add(&cli).unwrap();
        let request = |method: &str, path: &str, text: &str| {
            let mut routes = router(state.clone());
            let req = axum::http::Request::builder()
                .method(method)
                .uri(format!("/api/apps/{path}"))
                .body(Body::from(text.to_owned()))
                .unwrap();
            async move {
                let response = routes.call(req).await.unwrap();
                let status = response.status().as_u16();
                let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
                    .await
                    .unwrap();
                (
                    status,
                    serde_json::from_slice::<serde_json::Value>(&bytes).unwrap(),
                )
            }
        };
        let list = format!("{id}/skills");
        let path = format!("{list}/sample");
        let raw = "---\nname: sample\ndescription: Read it\n---\n中文\n";
        for (method, url, body, expected, code) in [
            ("GET", "unknown/skills", "", 404, "app_not_found"),
            ("GET", "cli/skills", "", 400, "skill_desktop_only"),
            ("PUT", "cli/skills/test", raw, 400, "skill_desktop_only"),
            ("DELETE", "cli/skills/test", "", 400, "skill_desktop_only"),
            ("DELETE", &path, "", 404, "skill_missing"),
            ("PUT", &path, "no yaml", 400, "skill_yaml"),
            (
                "PUT",
                &path,
                &raw.replace("sample", "bad--name"),
                400,
                "skill_name",
            ),
            (
                "PUT",
                &path,
                &"a".repeat(skills::MAX_BYTES + 1),
                413,
                "skill_size",
            ),
            ("PUT", &format!("{list}/..%2Fother"), raw, 400, "skill_name"),
        ] {
            let (status, json) = request(method, url, body).await;
            assert_eq!(
                (status, json["code"].as_str()),
                (expected, Some(code)),
                "{json}"
            );
        }
        assert_eq!(request("PUT", &path, raw).await.0, 200);
        let other = raw.replace("sample", "other");
        let second = format!("{list}/other");
        assert_eq!(request("PUT", &second, &other).await.0, 200);
        let (status, error) = request("PUT", &path, &other).await;
        assert_eq!(status, 409);
        assert_eq!(error["code"], "skill_exists");
        assert_eq!(request("DELETE", &second, "").await.0, 200);
        assert_eq!(
            request("POST", &format!("{id}/clear-data"), "").await.0,
            200
        );
        let (status, body) = request("GET", &list, "").await;
        assert_eq!(status, 200);
        assert_eq!(body["skills"][0]["raw"], raw);
        assert_eq!(body["skills"][0]["body_chars"], 2);
        assert_eq!(request("DELETE", &id, "").await.0, 200);
        assert!(state.skills.list(&id).unwrap().is_empty());
    }

    #[tokio::test]
    async fn memory_api_scopes_entries_and_deletes_them_only_with_the_app() {
        use tower::Service;
        let state = state(None, None);
        let id = uuid::Uuid::new_v4().to_string();
        let app = ManagedApp::for_test(&id, AppType::DesktopApp);
        state.store.add(&app).unwrap();
        for (id, kind) in [
            ("builtin-chrome", AppType::DesktopApp),
            ("remote", AppType::RemoteApp),
            ("cli", AppType::CliApp),
            ("service", AppType::BackgroundApp),
        ] {
            let mut other = ManagedApp::for_test(id, kind);
            other.name = id.into();
            state.store.add(&other).unwrap();
        }
        let request = |method: &str, path: &str, body: serde_json::Value, status: u16| {
            let mut routes = router(state.clone());
            let req = axum::http::Request::builder()
                .method(method)
                .uri(format!("/api/apps/{path}"));
            let req = if body.is_null() {
                req.body(Body::empty())
            } else {
                req.header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(body.to_string()))
            }
            .unwrap();
            async move {
                let response = routes.call(req).await.unwrap();
                assert_eq!(response.status().as_u16(), status);
                let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
                    .await
                    .unwrap();
                serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()
            }
        };
        let list = format!("{id}/memories");
        let other = "builtin-chrome/memories";
        let input = json!({"name":" 土豆姐 ", "value":"@poteto"});
        assert_eq!(
            request("GET", "missing/memories", json!(null), 404).await["code"],
            "app_not_found"
        );
        for kind in ["cli", "remote", "service"] {
            let url = format!("{kind}/memories");
            for (method, path) in [
                ("GET", url.clone()),
                ("POST", url.clone()),
                ("PUT", format!("{url}/x")),
                ("DELETE", format!("{url}/x")),
            ] {
                assert_eq!(
                    request(method, &path, input.clone(), 400).await["code"],
                    "memory_desktop_only"
                );
            }
        }
        assert_eq!(
            request("POST", &list, json!({}), 400).await["code"],
            "memory_invalid"
        );
        let saved = request("POST", &list, input.clone(), 200).await;
        assert_eq!(saved["app"], id);
        assert_eq!(saved["name"], "土豆姐");
        let entry = saved["id"].as_str().unwrap();
        let path = format!("{list}/{entry}");
        let second = request("POST", other, input.clone(), 200).await;
        for method in ["PUT", "DELETE"] {
            let error = request(method, &format!("{other}/{entry}"), input.clone(), 404).await;
            assert_eq!(error["code"], "memory_missing");
        }
        let another = request("POST", &list, json!({"name":"different", "value":"v"}), 200).await;
        for (method, url) in [("POST", &list), ("PUT", &path)] {
            let error = request(method, url, json!({"name":" DIFFERENT ", "value":"v"}), 409).await;
            assert_eq!(error["code"], "memory_exists");
        }
        request(
            "DELETE",
            &format!("{list}/{}", another["id"].as_str().unwrap()),
            json!(null),
            200,
        )
        .await;
        let edited = request("PUT", &path, json!({"name":"Alias", "value":"@new"}), 200).await;
        assert_eq!(edited["id"], entry);
        assert_eq!(edited["value"], "@new");
        for words in ["abc", &"字".repeat(201), "abcd\u{202e}", "abc\0d"] {
            request("POST", &list, json!({"value":words}), 400).await;
        }
        let habit = request("POST", &list, json!({"value":"我只看高分的"}), 200).await;
        assert_eq!(habit["name"], "");
        let habit_path = format!("{list}/{}", habit["id"].as_str().unwrap());
        let updated = request("PUT", &habit_path, json!({"value":"只看新书"}), 200).await;
        assert_eq!(updated["id"], habit["id"]);
        assert_eq!(updated["value"], "只看新书");
        assert_eq!(
            request(
                "POST",
                &list,
                json!({"name":"", "value":"“只看新书。”"}),
                409
            )
            .await["code"],
            "memory_exists"
        );
        assert_eq!(
            request("GET", &list, json!(null), 200).await["memories"],
            json!([updated, edited])
        );
        request("DELETE", &habit_path, json!(null), 200).await;
        request("POST", &format!("{id}/clear-data"), json!(null), 200).await;
        assert_eq!(
            request("GET", &list, json!(null), 200).await["memories"],
            json!([edited])
        );
        let blocked = state.test_entries.parent().unwrap().join("app-skills");
        std::fs::create_dir_all(blocked.parent().unwrap()).unwrap();
        std::fs::write(&blocked, "not a directory").unwrap();
        request("DELETE", &id, json!(null), 409).await;
        assert_eq!(
            request("GET", &list, json!(null), 200).await["memories"],
            json!([edited])
        );
        std::fs::remove_file(blocked).unwrap();
        request("DELETE", &id, json!(null), 200).await;
        state.store.add(&app).unwrap();
        assert_eq!(
            request("GET", &list, json!(null), 200).await["memories"],
            json!([])
        );
        assert_eq!(
            request("GET", other, json!(null), 200).await["memories"],
            json!([second])
        );
    }

    #[tokio::test]
    async fn deleting_a_desktop_app_removes_its_runtime() {
        let state = state(None, None);
        let app = ManagedApp::for_test(&uuid::Uuid::new_v4().to_string(), AppType::DesktopApp);
        state.store.add(&app).unwrap();
        assert_eq!(
            app_json(&state, &app, "stopped", None, 0)["sharing"],
            json!({"enabled": false, "restart_required": false})
        );
        let runtime = state.process.runtime_dir(&app.id);
        std::fs::create_dir_all(&runtime).unwrap();
        std::fs::write(runtime.join("failure.json"), "{}").unwrap();

        let response = delete_app(State(state.clone()), Path(app.id.clone())).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert!(!runtime.exists());
        assert!(state.store.get_optional(&app.id).unwrap().is_none());
    }

    #[tokio::test]
    async fn deleting_unstarted_chrome_preserves_unclaimed_external_data() {
        let state = state(None, None);
        for unavailable in [false, true] {
            let mut app =
                ManagedApp::for_test(&uuid::Uuid::new_v4().to_string(), AppType::DesktopApp);
            let external = state.test_entries.join(&app.id);
            std::fs::create_dir_all(&external).unwrap();
            app.chrome = Some(super::super::chrome::ChromeConfig {
                profile_dir: Some(external.to_string_lossy().into_owned()),
                ..Default::default()
            });
            super::super::chrome::refresh_command(&mut app).unwrap();
            state.store.add(&app).unwrap();
            if unavailable {
                std::fs::remove_dir(&external).unwrap();
            }
            let sentinel = if unavailable {
                external.clone()
            } else {
                external.join("keep")
            };
            std::fs::write(&sentinel, b"external user data").unwrap();
            let response = delete_app(State(state.clone()), Path(app.id.clone())).await;
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(std::fs::read(sentinel).unwrap(), b"external user data");
            assert!(state.store.get_optional(&app.id).unwrap().is_none());
        }
        std::fs::remove_dir_all(&state.test_entries).unwrap();
    }

    #[tokio::test]
    async fn start_checks_the_current_configuration_under_the_same_lock_as_http() {
        let state = state(None, None);
        let mut app = ManagedApp::for_test("tool", AppType::CliApp);
        state.store.add(&app).unwrap();
        let guard = state.config_operations.lock().await;
        let id = app.id.clone();
        let start = state.start_app(&id, |current| {
            assert_eq!(current.app_type, AppType::RemoteApp);
            assert!(state.config_operations.try_lock().is_err());
            Err(ApiError::new("not_desktop", "Not a desktop application"))
        });
        tokio::pin!(start);
        assert!(futures::poll!(&mut start).is_pending());
        app.app_type = AppType::RemoteApp;
        state.store.update(&app).unwrap();
        drop(guard);
        assert_eq!(start.await.unwrap_err().1.code, "not_desktop");
        assert_eq!(state.app_status(&app), AppStatus::Stopped);
    }

    fn restore_pair() -> (Arc<AppsState>, std::path::PathBuf, std::fs::File) {
        let state = state(None, None);
        let root = state.test_entries.parent().unwrap().to_owned();
        for id in ["first", "second"] {
            let mut app = ManagedApp::for_test(id, AppType::DesktopApp);
            app.name = id.into();
            state.store.add(&app).unwrap();
        }
        let dir = state.process.runtime_dir("first");
        std::fs::create_dir_all(&dir).unwrap();
        let lock = crate::remote::worker::try_runtime_lock(&dir, true).unwrap();
        std::fs::write(
            root.join("app_running_state.json"),
            r#"{"app_ids":["first","second"],"timestamp":1}"#,
        )
        .unwrap();
        (state, root, lock)
    }

    // Record the starts without spawning iVnc. Pause after the normal 500 ms
    // stagger, while the first desktop is still waiting on its old supervisor.
    async fn restore_with_busy_desktop(state: &AppsState, during_wait: impl FnOnce()) {
        use tokio::time::{timeout, Duration, Instant};
        let start = Instant::now();
        let restore = state.restore_running_state(|app| {
            if app.id == "second" {
                assert_eq!(start.elapsed(), Duration::ZERO);
            }
            assert!(!state.recovery.started_during_init(&app.id));
            assert!(state.recovery.started(&app.id));
            std::future::ready(Ok(None))
        });
        tokio::pin!(restore);
        assert!(timeout(Duration::from_millis(750), &mut restore)
            .await
            .is_err());
        assert_eq!(state.recovery.ids(std::time::Instant::now()), ["second"]);
        assert!(state.config_operations.try_lock().is_ok());
        during_wait();
        let limit = if state.recovery.started_during_init("first") || state.recovery.frozen() {
            110
        } else {
            610 // one poll and the usual stagger
        };
        timeout(Duration::from_millis(limit), restore)
            .await
            .unwrap()
            .unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn restore_starts_free_desktops_first_without_creating_locks() {
        use std::os::fd::AsRawFd;
        let (state, root, lock) = restore_pair();
        let second = state.process.runtime_dir("second");
        std::fs::create_dir(&second).unwrap();
        restore_with_busy_desktop(&state, || {
            assert!(!second.join("runtime.lock").exists());
            // A concurrent fork in a reaper test may have inherited the descriptor.
            assert_eq!(unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_UN) }, 0);
        })
        .await;
        assert_eq!(state.recovery.ids(Instant::now()), ["first", "second"]);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn busy_desktops_share_one_restore_deadline() {
        use tokio::time::{Duration, Instant};
        let (state, root, _first) = restore_pair();
        let second = state.process.runtime_dir("second");
        std::fs::create_dir(&second).unwrap();
        let _second = crate::remote::worker::try_runtime_lock(&second, true).unwrap();
        let start = Instant::now();
        state
            .restore_running_state(|app| {
                assert!(start.elapsed() >= Duration::from_secs(10));
                state.recovery.started(&app.id);
                std::future::ready(Ok(None))
            })
            .await
            .unwrap();
        assert!(start.elapsed() < Duration::from_secs(12));
        assert_eq!(
            state.recovery.ids(std::time::Instant::now()),
            ["first", "second"]
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn manual_start_while_waiting_is_not_repeated() {
        let (state, root, _lock) = restore_pair();
        restore_with_busy_desktop(&state, || assert!(state.recovery.started("first"))).await;
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn freeze_while_waiting_keeps_the_whole_restore_list() {
        let (state, root, _lock) = restore_pair();
        restore_with_busy_desktop(&state, || state.begin_shutdown()).await;
        assert!(!state.process.runtime_dir("second").exists());
        state.save_running_state().await.unwrap();
        let saved: serde_json::Value =
            serde_json::from_slice(&std::fs::read(root.join("app_running_state.json")).unwrap())
                .unwrap();
        assert_eq!(saved["app_ids"], json!(["first", "second"]));
        assert_eq!(saved["attempts"], 0);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn monitor_persists_starting_and_stopped_apps_without_ui_requests() {
        use std::fs;
        use tokio::time::{sleep, timeout, Duration};
        let state = state(None, None);
        let root = state.test_entries.parent().unwrap();
        fs::create_dir_all(root).unwrap();
        let path = root.join("app_running_state.json");
        let app = ManagedApp::for_test("local", AppType::DesktopApp);
        state.store.add(&app).unwrap();
        state.start_monitor();
        state.initialize_running_apps().await;
        let wait_for = |ids: serde_json::Value| {
            let path = &path;
            timeout(Duration::from_secs(2), async move {
                loop {
                    if let Ok(bytes) = fs::read(path) {
                        let saved: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
                        if saved["app_ids"] == ids {
                            return;
                        }
                    }
                    sleep(Duration::from_millis(10)).await;
                }
            })
        };
        state.process.testing_insert(&app.id, true);
        assert_eq!(state.app_status(&app), AppStatus::Starting);
        wait_for(json!(["local"])).await.unwrap();
        state.stop_app_processes(&app).await.unwrap();
        wait_for(json!([])).await.unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn remote_apps_are_started_and_stopped_on_this_instance() {
        let state = state(None, None);
        let app = ManagedApp {
            name: "Remote".into(),
            ..ManagedApp::for_test(&uuid::Uuid::new_v4().to_string(), AppType::RemoteApp)
        };
        state.store.add(&app).unwrap();
        state
            .remote
            .save_target(
                &app.id,
                &crate::remote::store::Target {
                    base_url: "http://192.168.1.2:8008".into(),
                    app_id: "shared".into(),
                    node_id: "node".into(),
                    name: "Remote".into(),
                    password: "password-one".into(),
                },
            )
            .unwrap();
        let id = || Path(app.id.clone());
        let json = || app_json(&state, &app, "stopped", None, 0);
        assert_eq!(json()["started"], false);
        assert_eq!(json()["remote_state"], "disconnected");
        assert_eq!(json()["remote_plaintext"], true);

        for _ in 0..2 {
            // Starting again is not an error.
            assert_eq!(
                start_app(State(state.clone()), id()).await.status(),
                StatusCode::OK
            );
        }
        assert_eq!(state.app_status(&app), AppStatus::Running);
        assert_eq!(json()["started"], true);
        assert_eq!(json()["remote_state"], "connecting");
        // Started remote applications are restored with running applications.
        assert_eq!(state.recovery.ids(Instant::now()), vec![app.id.clone()]);
        let stream_apps = || state.stream_apps(&state.store.list().unwrap());
        assert_eq!(
            stream_apps(),
            [crate::web::shared::StreamApp {
                id: app.id.clone(),
                name: "Remote".into(),
                name_revision: 0,
                can_rename: true,
                icon_version: None,
                kind: "remote",
                status: "connecting",
                preview_supported: false,
                unread: 0,
            }]
        );

        assert_eq!(
            stop_app(State(state.clone()), id()).await.status(),
            StatusCode::OK
        );
        assert_eq!(state.app_status(&app), AppStatus::Stopped);
        assert_eq!(json()["remote_state"], "disconnected");
        assert!(state.recovery.ids(Instant::now()).is_empty());
        assert!(stream_apps().is_empty());

        // Restore an old-format list, skipping deleted IDs and built-in Miao.
        let root = state.test_entries.parent().unwrap();
        std::fs::create_dir_all(root).unwrap();
        let path = root.join("app_running_state.json");
        let old = json!({"app_ids": ["deleted", BUILTIN_MIAO_ID, app.id], "timestamp": 1});
        std::fs::write(&path, old.to_string()).unwrap();
        state.initialize_running_apps().await;
        assert!(state.remote_started(&app.id));
        state.save_running_state().await.unwrap();
        let saved: serde_json::Value =
            serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        assert_eq!(saved["app_ids"], json!([app.id]));
        assert_eq!(saved["attempts"], 1);
        state.stop_app_processes(&app).await.unwrap();
        std::fs::remove_dir_all(root).unwrap();

        // Remote applications can start with this instance.
        let response = update_app(
            State(state.clone()),
            id(),
            axum::Json(json!({"autostart": true})),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        assert!(state.store.get(&app.id).unwrap().autostart);
        state.start_autostart_apps().await.unwrap();
        assert!(state.remote_started(&app.id));
    }

    #[tokio::test]
    async fn errors_keep_their_english_text_and_carry_codes() {
        let state = state(None, None);
        let body = |response: Response| async move {
            let status = response.status();
            let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap();
            (
                status,
                serde_json::from_slice::<serde_json::Value>(&bytes).unwrap(),
            )
        };
        let add = |body| add_app(State(state.clone()), axum::Json(body));
        let cli = json!({"name": "Tool", "app_type": "cli", "cli_binary_path": "/bin/true"});
        assert_eq!(add(cli.clone()).await.status(), StatusCode::CREATED);
        let (status, error) = body(add(cli).await).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(
            error,
            json!({
                "error": "App name 'Tool' already exists",
                "code": "app_name_exists",
                "params": {"name": "Tool"},
            })
        );
        let (status, error) = body(add(json!({"app_type": "cli"})).await).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(
            error,
            json!({"error": "missing name", "code": "app_name_required"})
        );
        let (_, error) = body(add(json!({"name": "x".repeat(257)})).await).await;
        assert_eq!(error["code"], "app_name_too_long");

        let tool = state
            .store
            .list()
            .unwrap()
            .into_iter()
            .find(|a| a.name == "Tool");
        let (status, error) =
            body(start_app(State(state.clone()), Path(tool.unwrap().id)).await).await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(error["code"], "cli_not_startable");
        let (status, error) =
            body(stop_app(State(state.clone()), Path("missing".into())).await).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(error["code"], "app_not_found");
    }

    #[test]
    fn tabs_reread_applications_only_after_a_change() {
        let state = state(None, None);
        let listed = state.publish_stream_apps(OrderedApps::default());
        assert_eq!(listed.apps.len(), 1);
        state
            .store
            .add(&ManagedApp::for_test("added", AppType::DesktopApp))
            .unwrap();
        // The periodic pass keeps the list it has.
        let listed = state.publish_stream_apps(listed);
        assert_eq!(listed.apps.len(), 1);
        state.refresh_stream_apps();
        assert_eq!(state.publish_stream_apps(listed).apps.len(), 2);
    }

    #[tokio::test]
    async fn rename_changes_only_the_name_and_respects_read_only_apps() {
        let state = state(None, None);
        ensure_builtin_chrome(&state.store).unwrap();
        let mut app = ManagedApp::for_test("rename-desktop", AppType::DesktopApp);
        app.name = "Rename desktop".into();
        app.env_vars = Some(HashMap::from([("KEEP".into(), "value".into())]));
        app.autostart = true;
        state.store.add(&app).unwrap();
        let before = state.store.get(&app.id).unwrap();
        let order = state.store.order().unwrap();
        let rename = |id: String, name: &str, revision| {
            rename_app(
                State(state.clone()),
                Path(id),
                Ok(axum::Json(RenameRequest {
                    name: name.to_owned(),
                    base_revision: revision,
                })),
            )
        };
        assert_eq!(
            rename(app.id.clone(), "Renamed desktop", 0).await.status(),
            StatusCode::OK
        );
        let mut expected = serde_json::to_value(before).unwrap();
        expected["name"] = json!("Renamed desktop");
        expected["name_revision"] = json!(1);
        assert_eq!(
            serde_json::to_value(state.store.get(&app.id).unwrap()).unwrap(),
            expected
        );
        assert_eq!(state.store.order().unwrap(), order);
        assert_eq!(
            rename(app.id.clone(), "Stale", 0).await.status(),
            StatusCode::CONFLICT
        );
        assert_eq!(
            rename(app.id.clone(), "Chrome", 1).await.status(),
            StatusCode::CONFLICT
        );
        assert_eq!(
            rename(app.id.clone(), "x\ny", 1).await.status(),
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            rename("missing".into(), "valid", 0).await.status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            rename(BUILTIN_MIAO_ID.into(), "Changed Miao", 0)
                .await
                .status(),
            StatusCode::FORBIDDEN
        );
        let chrome = state
            .store
            .list()
            .unwrap()
            .into_iter()
            .find(|a| a.name == "Chrome")
            .unwrap();
        assert_eq!(
            rename(chrome.id, "Browser alias", 0).await.status(),
            StatusCode::OK
        );
    }

    #[tokio::test]
    async fn remote_configuration_uses_name_versions_and_cannot_restore_a_stale_alias() {
        let state = state(None, None);
        let mut app = ManagedApp::for_test("rename-remote", AppType::RemoteApp);
        app.name = "Remote alias".into();
        state.store.add(&app).unwrap();
        state.store.rename(&app.id, "Toolbar alias", 0).unwrap();
        let update =
            |body| update_app(State(state.clone()), Path(app.id.clone()), axum::Json(body));
        assert_eq!(
            update(json!({"autostart": true})).await.status(),
            StatusCode::OK
        );
        assert_eq!(state.store.get(&app.id).unwrap().name, "Toolbar alias");
        assert_eq!(
            update(json!({"name": "Stale alias", "name_revision": 0, "autostart": false}))
                .await
                .status(),
            StatusCode::CONFLICT
        );
        assert!(state.store.get(&app.id).unwrap().autostart);
        assert_eq!(
            update(json!({"name": "Current alias", "name_revision": 1}))
                .await
                .status(),
            StatusCode::OK
        );
        assert_eq!(state.store.get(&app.id).unwrap().name_revision, 2);
        // Legacy clients without revisions still pass through the same validator.
        assert_eq!(
            update(json!({"name": "bad\nname"})).await.status(),
            StatusCode::BAD_REQUEST
        );
        assert_eq!(state.store.get(&app.id).unwrap().name, "Current alias");
    }
}
