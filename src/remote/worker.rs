//! One compositor per shared desktop application. The application keeps the
//! shared host filesystem and network, a private display and audio session,
//! and at most one visible camera from an isolated pool. This is not a
//! security boundary between mutually untrusted processes of the same UID.
use super::store::{private_write, truncate};
use crate::{
    apps::app::{AppType, ManagedApp},
    config::Config,
};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{Read, Write},
    net::{Ipv4Addr, TcpListener},
    os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd},
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    os::unix::process::ExitStatusExt,
    path::{Path, PathBuf},
    process::{Command, ExitStatus, Stdio},
    sync::OnceLock,
    time::{Duration, Instant},
};

static PARENT_CONFIG: OnceLock<Config> = OnceLock::new();
static PARENT_RUNTIME: OnceLock<std::sync::Arc<crate::runtime_settings::RuntimeSettings>> =
    OnceLock::new();
static WORKER: OnceLock<Launch> = OnceLock::new();
static READY: OnceLock<fs::File> = OnceLock::new();
static WINDOW_SEEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn window_seen() {
    if let Some(launch) = launch() {
        if !WINDOW_SEEN.swap(true, std::sync::atomic::Ordering::Relaxed) {
            if let Some(path) = launch
                .env
                .iter()
                .find(|(k, _)| k == "HOME")
                .and_then(|(_, home)| Path::new(home).parent())
                .map(|dir| dir.join("launch-info.json"))
            {
                std::thread::spawn(move || crate::apps::compat::mark_window_seen_at(&path));
            }
        }
    }
}

const WINDOW_FILE: &str = "window.json";

#[derive(Serialize, Deserialize)]
struct WindowState {
    generation: String,
    ready: bool,
}

/// Only /api/apps reads this snapshot. Old workers and other launches are unknown.
pub fn window_ready(root: &Path, generation: &str) -> Option<bool> {
    let data = crate::apps::launch::read_tail(&root.join(WINDOW_FILE))?;
    let state: WindowState = serde_json::from_str(&data).ok()?;
    (state.generation == generation).then_some(state.ready)
}

/// One ordered writer off the compositor thread. Publish the initial empty
/// display even if no viewer connects, then only first/last window changes.
pub fn window_updates(
    runtime: &tokio::runtime::Handle,
    root: &Path,
    generation: &str,
) -> tokio::sync::watch::Sender<bool> {
    let path = root.join(WINDOW_FILE);
    let generation = generation.to_owned();
    let (tx, mut rx) = tokio::sync::watch::channel(false);
    runtime.spawn(async move {
        loop {
            let state = WindowState {
                generation: generation.clone(),
                ready: *rx.borrow_and_update(),
            };
            let path = path.clone();
            let _ = tokio::task::spawn_blocking(move || {
                if let Err(error) = private_write(&path, &serde_json::to_vec(&state).unwrap()) {
                    let _ = fs::remove_file(path);
                    log::warn!("Cannot publish application window state: {error}");
                }
            })
            .await;
            if rx.changed().await.is_err() {
                break;
            }
        }
    });
    tx
}

pub fn update_windows(tx: &tokio::sync::watch::Sender<bool>, ready: bool) -> bool {
    if *tx.borrow() != ready {
        if ready {
            window_seen();
        }
        tx.send_replace(ready);
    }
    WINDOW_SEEN.load(std::sync::atomic::Ordering::Relaxed)
}

const LOG_LIMIT: u64 = 8 * 1024 * 1024;
/// Why the last start of a runtime failed before it became ready.
const FAILURE_FILE: &str = "failure.json";
const FAILURE_LENGTH: usize = 400;
const EXIT_FILE: &str = "application-exit.json";

/// Published before worker teardown, independent of whether the supervisor
/// already advertised readiness. A previous runtime's result never applies.
#[derive(Serialize, Deserialize)]
struct ApplicationExit {
    generation: String,
    status: i32,
    window_seen: bool,
}

fn save_exit(
    root: &Path,
    generation: &str,
    mut report: impl Read,
    window_seen: bool,
) -> Result<(), String> {
    let mut raw = [0; 4];
    if report.read_exact(&mut raw).is_err() {
        // Intentional group shutdown, or the reaper itself failed.
        return Ok(());
    }
    let exit = ApplicationExit {
        generation: generation.to_owned(),
        status: i32::from_ne_bytes(raw),
        window_seen,
    };
    private_write(&root.join(EXIT_FILE), &serde_json::to_vec(&exit).unwrap())
}

pub fn application_exit(root: &Path, generation: &str) -> Option<(ExitStatus, bool)> {
    let data = crate::apps::launch::read_tail(&root.join(EXIT_FILE))?;
    let exit: ApplicationExit = serde_json::from_str(&data).ok()?;
    let status = ExitStatus::from_raw(exit.status);
    (exit.generation == generation && (status.code().is_some() || status.signal().is_some()))
        .then_some((status, exit.window_seen))
}

/// Why a runtime failed before it became ready, for the manager to report.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Failure {
    pub message: String,
}

pub fn failure(root: &Path) -> Option<Failure> {
    serde_json::from_str(&crate::apps::launch::read_tail(&root.join(FAILURE_FILE))?).ok()
}

pub fn set_parent_config(
    config: Config,
    runtime: std::sync::Arc<crate::runtime_settings::RuntimeSettings>,
) {
    crate::shell_profile::configure(&config);
    let _ = PARENT_CONFIG.set(config);
    let _ = PARENT_RUNTIME.set(runtime);
}
pub fn is_worker() -> bool {
    WORKER.get().is_some()
}
pub fn launch() -> Option<&'static Launch> {
    WORKER.get()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Launch {
    pub app: ManagedApp,
    pub config: Config,
    pub root: PathBuf,
    pub generation: String,
    #[serde(default)]
    verbose: bool,
    /// The application's environment apart from its session, as the manager
    /// builds it for the main desktop too; see `native::app_environment`.
    pub env: Vec<(std::ffi::OsString, std::ffi::OsString)>,
    /// The manager user's real HOME, captured before it is replaced with the
    /// application's isolated HOME. Used to load shell profile files.
    #[serde(default)]
    pub profile_home: Option<PathBuf>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Endpoint {
    pub port: u16,
    pub password: String,
    pub generation: String,
    pub supervisor: u32,
}

/// Where runtimes keep their state, one directory per application.
pub fn runtimes_dir() -> PathBuf {
    crate::paths::ivnc_home().join("runtimes")
}
pub fn runtime_dir(id: &str) -> PathBuf {
    runtimes_dir().join(id)
}
pub fn endpoint(id: &str) -> Result<Endpoint, String> {
    endpoint_in(&runtimes_dir(), id)
}
/// The endpoint a ready runtime published below `runtimes`.
pub fn endpoint_in(runtimes: &Path, id: &str) -> Result<Endpoint, String> {
    if !super::valid_id(id) {
        return Err("Invalid application ID".into());
    }
    let endpoint: Endpoint = serde_json::from_slice(
        &fs::read(runtimes.join(id).join("endpoint.json"))
            .map_err(|_| "Application runtime is not ready; check its log")?,
    )
    .map_err(|e| format!("Invalid runtime endpoint: {e}"))?;
    if unsafe { libc::kill(endpoint.supervisor as i32, 0) } != 0
        || application_exit(&runtimes.join(id), &endpoint.generation).is_some()
    {
        return Err("Application runtime has stopped".into());
    }
    Ok(endpoint)
}

/// Variables of the manager's own display, audio and bus session, and its own
/// settings. A runtime brings its own session; `IVNC_HOME` is set explicitly.
fn session_env(key: &str) -> bool {
    matches!(
        key,
        "WAYLAND_DISPLAY" | "WAYLAND_SOCKET" | "DISPLAY" | "XDG_RUNTIME_DIR"
    ) || key.starts_with("PULSE_")
        || key.starts_with("DBUS_")
        || key.starts_with("IVNC_")
}

pub fn command(
    app: &ManagedApp,
    generation: &str,
) -> Result<Command, crate::apps::error::ApiError> {
    if app.app_type != AppType::DesktopApp || !super::valid_id(&app.id) {
        return Err("Only managed desktop applications have a runtime".into());
    }
    let home = crate::paths::prepare_app_home(&app.id)?;
    crate::apps::launch::validate_home(&home)?;
    let root = runtime_dir(&app.id);
    fs::create_dir_all(&root).map_err(|e| e.to_string())?;
    fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).map_err(|e| e.to_string())?;
    let _ = fs::remove_file(root.join(FAILURE_FILE));
    let _ = fs::remove_file(root.join(EXIT_FILE));
    let mut config = PARENT_CONFIG.get().cloned().unwrap_or_default();
    if let Some(runtime) = PARENT_RUNTIME.get() {
        config.input.enable_binary_clipboard = runtime.binary_clipboard_enabled();
    }
    // Preserve explicit display locks across the worker's clean environment.
    let ui = crate::config::ui::UiConfig::from_env(&config);
    if let Ok((desktop, true)) = crate::display::initial_desktop(&config, &ui) {
        config.display.width = desktop.size.width;
        config.display.height = desktop.size.height;
        config.display.scale = desktop.scale;
        config.display.locked = true;
    }
    // The supervisor assigns a free loopback port; only it and the gateway connect.
    config.http.port = 0;
    config.http.host = "127.0.0.1".into();
    config.http.tls = false;
    config.http.basic_auth_enabled = true;
    config.http.basic_auth_password = super::token();
    config.input.enable_commands = false;
    config.input.upload_dir = home.join("Downloads").to_string_lossy().into();
    config.terminal.enabled = false;
    config.agent.enabled = false;
    config.ui_features.terminal_enabled = false;
    config.ui_features.console_enabled = false;
    config.ui_features.proxy_enabled = false;
    config.webrtc.public_candidate = None;
    config.webrtc.candidate_from_host_header = false;
    config.server.pidfile = root.join("worker.pid");
    // This runs in the manager, where HOME is still the user's real home. The
    // worker supervisor below already has the app's isolated HOME instead.
    let real_home = std::env::var_os("HOME").map(PathBuf::from);
    let launch = Launch {
        app: app.clone(),
        config,
        root: root.clone(),
        generation: generation.to_owned(),
        verbose: log::log_enabled!(log::Level::Debug),
        env: crate::apps::native::app_environment(app, &home, std::env::vars_os())
            .into_iter()
            .collect(),
        profile_home: real_home,
    };
    private_write(
        &root.join("launch.json"),
        &serde_json::to_vec(&launch).map_err(|e| e.to_string())?,
    )?;
    let mut cmd = Command::new("/proc/self/exe");
    cmd.arg("--app-supervisor").arg(root.join("launch.json"));
    for (key, _) in std::env::vars_os() {
        if key.to_str().is_some_and(session_env) {
            cmd.env_remove(key);
        }
    }
    // The same HOME as in the main desktop, so both share the application's data.
    cmd.env("IVNC_HOME", crate::paths::ivnc_home())
        .env("HOME", &home);
    start_log(&crate::apps::native::log_path(&app.id))?;
    let logfile = open_log(&root.join("runtime.log"))?;
    cmd.stderr(Stdio::from(logfile.try_clone().map_err(|e| e.to_string())?))
        .stdout(Stdio::from(logfile));
    Ok(cmd)
}

fn start_log(path: &Path) -> Result<(), String> {
    let mut log = open_log(path)?;
    let mut time: libc::tm = unsafe { std::mem::zeroed() };
    let now = unsafe { libc::time(std::ptr::null_mut()) };
    unsafe { libc::localtime_r(&now, &mut time) };
    // Neither argv nor environment values belong in this separator. A program
    // may have left its last line unterminated.
    let newline = if log.metadata().is_ok_and(|m| m.len() > 0) {
        "\n"
    } else {
        ""
    };
    writeln!(
        log,
        "{newline}{} at {:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        crate::apps::launch::START_MARKER,
        time.tm_year + 1900,
        time.tm_mon + 1,
        time.tm_mday,
        time.tm_hour,
        time.tm_min,
        time.tm_sec
    )
    .map_err(|e| e.to_string())
}

/// Appends to the application log, keeping one previous generation. The log is
/// inside the application's writable data, so a planted symlink is discarded.
pub fn open_log(path: &Path) -> Result<fs::File, String> {
    if let Ok(meta) = fs::symlink_metadata(path) {
        if !meta.is_file() {
            let _ = fs::remove_file(path);
        } else if meta.len() > LOG_LIMIT {
            let _ = fs::rename(path, path.with_extension("log.1"));
        }
    }
    append_log(path).map_err(|e| format!("Cannot open application log: {e}"))
}

fn append_log(path: &Path) -> std::io::Result<fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    let file = fs::OpenOptions::new()
        .append(true)
        .create(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(std::io::Error::other("Not a regular log file"));
    }
    Ok(file)
}

/// Creates a close-on-exec pipe; the caller decides which end a child inherits.
fn pipe() -> Result<(OwnedFd, OwnedFd), String> {
    let mut fds = [0; 2];
    if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    Ok(unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) })
}

/// Lets a child inherit the given descriptors across exec.
fn inherit_fds(cmd: &mut tokio::process::Command, fds: Vec<RawFd>) {
    unsafe {
        cmd.pre_exec(move || {
            for fd in &fds {
                if libc::fcntl(*fd, libc::F_SETFD, 0) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
            }
            Ok(())
        });
    }
}

const HTTP_FD: &str = "IVNC_HTTP_LISTENER_FD";
const READY_FD: &str = "IVNC_READY_FD";

/// The supervisor's copy lives exactly through spawn, including on error.
fn spawn_worker(
    mut worker: tokio::process::Command,
    mut inherited: Vec<RawFd>,
    config: &mut Config,
) -> Result<tokio::process::Child, String> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .map_err(|e| format!("Cannot bind application HTTP listener: {e}"))?;
    config.http.port = listener.local_addr().map_err(|e| e.to_string())?.port();
    worker.env(HTTP_FD, listener.as_raw_fd().to_string());
    inherited.push(listener.as_raw_fd());
    inherit_fds(&mut worker, inherited);
    worker
        .spawn()
        .map_err(|e| format!("Cannot start application worker: {e}"))
}

/// Claim each inherited descriptor once, before spawning any helpers.
fn inherited_fd(name: &str) -> Result<OwnedFd, String> {
    let value = std::env::var(name);
    std::env::remove_var(name);
    let fd = value
        .map_err(|_| format!("Missing worker descriptor {name}"))?
        .parse::<RawFd>()
        .map_err(|_| format!("Invalid worker descriptor {name}"))?;
    // Only descriptors explicitly passed across exec have CLOEXEC clear.
    if fd <= 2
        || unsafe { libc::fcntl(fd, libc::F_GETFD) } != 0
        || unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) } != 0
    {
        return Err(format!("Invalid worker descriptor {name}"));
    }
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

fn http_listener(fd: OwnedFd, port: u16) -> Result<TcpListener, String> {
    use rustix::net::{ipproto, sockopt};
    if sockopt::socket_acceptconn(&fd) != Ok(true)
        || sockopt::socket_protocol(&fd) != Ok(Some(ipproto::TCP))
    {
        return Err("Invalid worker HTTP descriptor: expected a listening TCP socket".into());
    }
    let listener = TcpListener::from(fd);
    let expected = (Ipv4Addr::LOCALHOST, port).into();
    if listener.local_addr().ok() != Some(expected) {
        return Err(format!("Worker HTTP listener must be bound to {expected}"));
    }
    listener
        .set_nonblocking(true)
        .map_err(|e| format!("Cannot set worker HTTP listener nonblocking: {e}"))?;
    Ok(listener)
}

async fn parent_exited(parent: i32) {
    loop {
        tokio::time::sleep(Duration::from_secs(1)).await;
        if unsafe { libc::getppid() } != parent {
            return;
        }
    }
}

/// Reads the launch description and removes it: it holds the worker password.
fn read_launch(path: &Path) -> Result<Launch, String> {
    let data = fs::read(path).map_err(|e| e.to_string())?;
    let _ = fs::remove_file(path);
    serde_json::from_slice(&data).map_err(|e| e.to_string())
}

pub(crate) fn try_runtime_lock(root: &Path, create: bool) -> std::io::Result<fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    let lock = fs::OpenOptions::new()
        .write(true)
        .create(create)
        .truncate(false)
        .custom_flags(libc::O_NONBLOCK)
        .open(root.join("runtime.lock"))?;
    if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(lock)
}

/// Probe without creating anything or retaining the lock during launch.
pub fn runtime_busy(root: &Path) -> bool {
    try_runtime_lock(root, false).is_err_and(|e| e.kind() == std::io::ErrorKind::WouldBlock)
}

pub async fn supervise(path: &Path) -> Result<(), String> {
    // The manager may run spawns on any thread, so lifetime is tied to the parent
    // process here rather than through a thread-bound parent-death signal.
    let parent = unsafe { libc::getppid() };
    let mut launch = read_launch(path)?;
    // Handled from here on, so that the supervisor outlives its own process group.
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        .map_err(|e| e.to_string())?;
    // The manager starts this supervisor in a detached session, with its PID
    // also the process group ID. Runtime/reaper children stay in that group;
    // do not detach them individually or group-based shutdown would miss them.
    // Processes the application leaves behind become the supervisor's children.
    if unsafe { libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0) } != 0 {
        return Err("Cannot track application processes".into());
    }
    let root = launch.root.clone();
    let app_log = crate::apps::native::log_path(&launch.app.id);
    let lock = try_runtime_lock(&root, true).map_err(|e| {
        if e.kind() == std::io::ErrorKind::WouldBlock {
            record_failure(
                &root,
                &app_log,
                "Application runtime is already owned by another supervisor",
            )
        } else {
            e.to_string()
        }
    })?;
    // Unix socket paths are limited to 108 bytes, so the display and audio
    // sockets live in a short private directory.
    let runtime_dir = PathBuf::from(format!("/tmp/ivnc-{}", &launch.generation[..16]));
    // Pin the open file descriptions, without reserving any device yet.
    // If the worker dies while a reader is attached, the supervisor keeps
    // its flock until the application and its descendants have exited.
    let camera_files = crate::uplink::devices::supervise_cameras(&mut launch.config.uplink);
    let stop = tokio::select! {
        started = start_runtime(launch, &runtime_dir, &camera_files) => match started {
            Ok(Some(runtime)) => runtime.run(parent, &mut term).await,
            Ok(None) => Stop::Ended(Ok(())),
            Err(message) => Stop::Ended(Err(record_failure(&root, &app_log, &message))),
        },
        _ = term.recv() => Stop::Signalled,
        _ = parent_exited(parent) => Stop::Ended(Ok(())),
    };
    let _ = fs::remove_file(root.join("endpoint.json"));
    let ended = end_process_group(matches!(stop, Stop::Signalled)).await;
    let _ = fs::remove_dir_all(&runtime_dir);
    if !ended {
        eprintln!("Application processes did not exit after SIGTERM; killing them");
        // Keep runtime.lock until SIGKILL takes the supervisor with the group.
        unsafe { libc::kill(0, libc::SIGKILL) };
    }
    drop(lock);
    match stop {
        Stop::Signalled => Ok(()),
        Stop::Ended(result) => result,
    }
}

/// Why a supervisor stops its runtime.
enum Stop {
    /// SIGTERM, which the manager sends to the whole process group.
    Signalled,
    Ended(Result<(), String>),
}

/// Records why a runtime failed before it became ready and returns the message.
fn record_failure(root: &Path, app_log: &Path, message: &str) -> String {
    let failure = Failure {
        message: truncate(message, FAILURE_LENGTH),
    };
    let _ = private_write(
        &root.join(FAILURE_FILE),
        &serde_json::to_vec(&failure).unwrap(),
    );
    if let Ok(mut log) = append_log(app_log) {
        let _ = writeln!(
            log,
            "\n[iVnc] Application startup failed: {}",
            failure.message
        );
    }
    failure.message
}

/// Asks the worker, its helpers and the application to exit. The supervisor
/// leads their process group and handles SIGTERM itself. After the manager's
/// SIGTERM they first get time to exit on their own, because a second SIGTERM
/// makes Chrome abandon its orderly shutdown. Returns whether all of them
/// exited in time, well before the manager's own SIGKILL.
async fn end_process_group(signalled: bool) -> bool {
    if signalled && all_exited(Duration::from_secs(2)).await {
        return true;
    }
    unsafe { libc::kill(0, libc::SIGTERM) };
    all_exited(Duration::from_secs(if signalled { 1 } else { 3 })).await
}

async fn all_exited(within: Duration) -> bool {
    let deadline = Instant::now() + within;
    loop {
        // As a subreaper, no children left means no descendants left.
        match unsafe { libc::waitpid(-1, std::ptr::null_mut(), libc::WNOHANG) } {
            -1 if std::io::Error::last_os_error().raw_os_error() == Some(libc::ECHILD) => {
                return true
            }
            0 | -1 if Instant::now() >= deadline => return false,
            0 | -1 => tokio::time::sleep(Duration::from_millis(50)).await,
            _ => {}
        }
    }
}

/// A runtime that became ready, and what the supervisor keeps for it.
struct Runtime {
    root: PathBuf,
    child: tokio::process::Child,
    _bus: Option<super::notifications::Bus>,
}

async fn start_runtime(
    mut launch: Launch,
    runtime_dir: &Path,
    cameras: &[fs::File],
) -> Result<Option<Runtime>, String> {
    let _ = fs::remove_file(launch.root.join("endpoint.json"));
    // Creating it fails if anything else claimed the name first.
    fs::DirBuilder::new()
        .mode(0o700)
        .create(runtime_dir)
        .map_err(|e| format!("Cannot create application runtime directory: {e}"))?;
    let bus = super::notifications::attach(&mut launch, runtime_dir).await;
    // The launch description, including the worker password, travels through a
    // pipe and is never written where the application can read it.
    let (launch_read, launch_write) = pipe()?;
    let (ready_read, ready_write) = pipe()?;
    let mut worker = tokio::process::Command::new("/proc/self/exe");
    if launch.verbose {
        worker.arg("--verbose");
    }
    worker
        .stdin(Stdio::null())
        .arg("--app-worker")
        .arg(format!("/proc/self/fd/{}", launch_read.as_raw_fd()))
        .env("XDG_RUNTIME_DIR", runtime_dir)
        .env(READY_FD, ready_write.as_raw_fd().to_string())
        .env(
            "IVNC_HOME",
            crate::paths::app_dir(&launch.app.id).join("worker-state"),
        )
        .current_dir(crate::paths::app_home(&launch.app.id));
    let camera_fds: Vec<_> = cameras.iter().map(AsRawFd::as_raw_fd).collect();
    let mut inherited = vec![launch_read.as_raw_fd(), ready_write.as_raw_fd()];
    inherited.extend_from_slice(&camera_fds);
    let mut child = spawn_worker(worker, inherited, &mut launch.config)?;
    drop((launch_read, ready_write));
    let description = serde_json::to_vec(&(&launch, camera_fds)).map_err(|e| e.to_string())?;
    std::thread::spawn(move || {
        let _ = fs::File::from(launch_write).write_all(&description);
    });
    let port = launch.config.http.port;
    if !wait_for_worker(&mut child, ready_read, port).await? {
        return Ok(None);
    }
    // A short-lived command can already have finished by the first health
    // check, while the worker is still cleaning up.
    if let Some((status, _)) = application_exit(&launch.root, &launch.generation) {
        return if status.success() {
            Ok(None)
        } else {
            Err(format!("Application exited: {status}"))
        };
    }
    let endpoint = Endpoint {
        port,
        password: launch.config.http.basic_auth_password.clone(),
        generation: launch.generation,
        supervisor: std::process::id(),
    };
    private_write(
        &launch.root.join("endpoint.json"),
        &serde_json::to_vec(&endpoint).unwrap(),
    )?;
    Ok(Some(Runtime {
        root: launch.root,
        child,
        _bus: bus,
    }))
}

/// A queued probe can wait a full second. Keep it in flight across readiness
/// messages, and race both against worker exit and a single startup deadline.
/// A clean close before the first successful probe returns false.
async fn wait_for_worker(
    child: &mut tokio::process::Child,
    ready: OwnedFd,
    port: u16,
) -> Result<bool, String> {
    use tokio::io::{AsyncBufReadExt, BufReader};
    use tokio::time::{sleep, sleep_until, Instant};

    let pipe = tokio::net::unix::pipe::Receiver::from_owned_fd(ready).map_err(|e| e.to_string())?;
    let mut reports = BufReader::new(pipe).lines();
    let http = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(1))
        .build()
        .map_err(|e| e.to_string())?;
    let health = async {
        let url = format!("http://127.0.0.1:{port}/health");
        loop {
            match http.get(&url).send().await {
                Ok(response) if response.status().is_success() => return,
                // A timeout already paced this attempt. Queue the next probe now.
                Err(error) if error.is_timeout() => continue,
                _ => sleep(Duration::from_millis(100)).await,
            }
        }
    };
    tokio::pin!(health);
    let mut deadline = Instant::now() + Duration::from_secs(60);
    let mut application_ready = false;
    let mut healthy = false;
    let mut exited = None;
    let mut closed = false;
    loop {
        let starting = !closed && exited.is_none();
        // Check pending reports and exit before publishing a healthy endpoint.
        tokio::select! {
            biased;
            line = reports.next_line(), if !closed => match line.map_err(|e| e.to_string())?.as_deref() {
                Some("ready") => application_ready = true,
                Some(error) => return Err(error.strip_prefix(STARTUP_FAILED).unwrap_or(error).into()),
                None => closed = true,
            },
            result = child.wait(), if exited.is_none() => {
                exited = Some(result.map_err(|e| e.to_string())?);
            },
            _ = sleep_until(deadline) => break,
            _ = &mut health, if starting && !healthy => healthy = true,
            _ = std::future::ready(()), if starting && healthy && application_ready => return Ok(true),
        }
        // EOF and SIGCHLD can arrive in either order. Drain the last report
        // and distinguish a normal close without waiting for the HTTP probe.
        if closed && exited.is_some() {
            break;
        }
        if closed || exited.is_some() {
            deadline = deadline.min(Instant::now() + Duration::from_millis(100));
        }
    }
    if let Some(status) = exited {
        if application_ready && status.success() {
            return Ok(false);
        }
        return Err(format!("Application worker exited: {status}"));
    }
    if closed {
        return Err("Application worker closed its readiness channel during startup".into());
    }
    Err("Application worker did not become ready".into())
}

const STARTUP_FAILED: &str = "failed: ";

/// Application startup and HTTP startup run concurrently. Keep the write end
/// available for HTTP failures even if the app has already sent "ready".
/// Each bounded line fits in one atomic pipe write.
fn report_startup(result: Result<(), &str>) -> Result<(), String> {
    let report = match result {
        Ok(()) => "ready\n".to_owned(),
        Err(error) => format!("{STARTUP_FAILED}{}\n", truncate(error, FAILURE_LENGTH)),
    };
    READY
        .get()
        .ok_or("Missing readiness channel")?
        .write_all(report.as_bytes())
        .map_err(|e| e.to_string())
}

impl Runtime {
    async fn run(mut self, parent: i32, term: &mut tokio::signal::unix::Signal) -> Stop {
        let stop = tokio::select! {
            r = self.child.wait() => Stop::Ended(match r {
                Ok(status) if status.success() => Ok(()),
                Ok(_) => Err("Application worker exited unexpectedly".into()),
                Err(e) => Err(e.to_string()),
            }),
            _ = term.recv() => Stop::Signalled,
            _ = tokio::signal::ctrl_c() => Stop::Ended(Ok(())),
            _ = parent_exited(parent) => Stop::Ended(Ok(())),
        };
        let _ = fs::remove_file(self.root.join("endpoint.json"));
        stop
    }
}

/// Runs before any threads or private audio helpers exist.
pub fn prepare(path: &Path) -> Result<(Config, TcpListener), String> {
    READY
        .set(inherited_fd(READY_FD)?.into())
        .map_err(|_| "Worker already initialized")?;
    // Release builds abort before Tokio can deliver a JoinError.
    #[cfg(panic = "abort")]
    {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |panic| {
            let message = format!("Application worker {panic}").replace('\n', " ");
            let _ = report_startup(Err(&message));
            previous(panic);
        }));
    }
    prepare_inner(path).inspect_err(|error| {
        let _ = report_startup(Err(error));
    })
}

fn prepare_inner(path: &Path) -> Result<(Config, TcpListener), String> {
    let (mut launch, camera_fds): (Launch, Vec<RawFd>) =
        serde_json::from_slice(&fs::read(path).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
    if let Some(fd) = path
        .file_name()
        .and_then(|n| n.to_str())
        .and_then(|n| n.parse::<RawFd>().ok())
    {
        unsafe { libc::close(fd) };
    }
    let listener = http_listener(inherited_fd(HTTP_FD)?, launch.config.http.port)?;
    let runtime_dir = std::env::var("XDG_RUNTIME_DIR").map_err(|_| "Missing runtime directory")?;
    fs::create_dir_all(&runtime_dir).map_err(|e| e.to_string())?;
    fs::set_permissions(&runtime_dir, fs::Permissions::from_mode(0o700))
        .map_err(|e| e.to_string())?;
    fs::create_dir_all(&launch.config.input.upload_dir).map_err(|e| e.to_string())?;
    crate::uplink::devices::prepare_cameras(&mut launch.config.uplink, camera_fds)?;
    if let Err(error) = start_private_audio(Path::new(&runtime_dir), &mut launch.config) {
        if launch.config.audio.enabled {
            return Err(error);
        }
        eprintln!("Microphone unavailable, private audio failed");
        launch.config.uplink.microphone = false;
    }
    let config = launch.config.clone();
    WORKER
        .set(launch)
        .map_err(|_| "Worker already initialized")?;
    Ok((config, listener))
}

fn wait_for(path: &Path, child: &mut std::process::Child, what: &str) -> Result<(), String> {
    for _ in 0..100 {
        if path.exists() {
            return Ok(());
        }
        if child.try_wait().map_err(|e| e.to_string())?.is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    let _ = child.kill();
    let _ = child.wait();
    Err(format!("{what} did not become ready"))
}

fn start_private_audio(runtime_dir: &Path, settings: &mut Config) -> Result<(), String> {
    let microphone = settings.uplink.enabled && settings.uplink.microphone;
    if !settings.audio.enabled && !microphone {
        return Ok(());
    }
    // Explicit modules avoid discovering or connecting to any host sound service.
    let config = runtime_dir.join("pulse.pa");
    let socket = runtime_dir.join("pulse.sock");
    // Never fall back to the host server, even on startup failure.
    std::env::set_var("PULSE_SERVER", format!("unix:{}", socket.display()));
    let modules = if microphone {
        ".nofail\n\
         load-module module-null-sink sink_name=ivnc_mic rate=48000 channels=2 sink_properties=device.description=iVnc_Microphone\n\
         load-module module-remap-source master=ivnc_mic.monitor source_name=ivnc_input source_properties=device.description=iVnc_Microphone\n\
         set-default-source ivnc_input\n.fail\n"
    } else {
        ""
    };
    fs::write(
        &config,
        format!(
            "load-module module-null-sink sink_name=app rate=48000 channels=2\n\
         {modules}set-default-sink app\n\
         load-module module-native-protocol-unix socket={} auth-anonymous=1\n",
            socket.display()
        ),
    )
    .map_err(|e| e.to_string())?;
    let mut pulse = match Command::new("pulseaudio")
        .args([
            "--daemonize=no",
            "--use-pid-file=no",
            "--exit-idle-time=-1",
            "--disallow-exit",
            "--disable-shm",
            "--log-target=stderr",
            "-n",
            "-F",
        ])
        .arg(&config)
        .spawn()
    {
        Ok(child) => child,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            // The manager already warns about the missing program. Keep
            // PULSE_SERVER private and let the application run silently.
            settings.audio.enabled = false;
            settings.uplink.microphone = false;
            return Ok(());
        }
        Err(e) => {
            return Err(format!(
                "Private application audio requires PulseAudio: {e}"
            ))
        }
    };
    wait_for(&socket, &mut pulse, "Private application audio")?;
    // Only the worker capture thread receives this override.
    std::env::set_var("PULSE_SOURCE", "app.monitor");
    Ok(())
}

// Both a normal close and a crash request orderly worker cleanup via SIGTERM.
// Preserve the difference for the supervisor and the manager's watchdog.
static APPLICATION_FAILED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

pub fn application_failed() -> bool {
    APPLICATION_FAILED.load(std::sync::atomic::Ordering::SeqCst)
}

/// The worker cannot keep running without its web service. Stop the compositor
/// through its normal shutdown path, preserving the failure for the watchdog.
pub async fn watch_web_service(
    service: tokio::task::JoinHandle<Result<(), Box<dyn std::error::Error + Send + Sync>>>,
    running: std::sync::Arc<std::sync::atomic::AtomicBool>,
) {
    use std::sync::atomic::Ordering;
    let result = service.await;
    if !running.swap(false, Ordering::SeqCst) {
        return;
    }
    let error = match result {
        Ok(Ok(())) => return,
        Ok(Err(error)) => format!("Application web service failed: {error}"),
        Err(error) => format!("Application web service task failed: {error}"),
    };
    APPLICATION_FAILED.store(true, Ordering::SeqCst);
    let _ = report_startup(Err(&error));
    eprintln!("{error}");
}

/// Start the application only after its private display exists.
pub fn start_application() -> Result<(), String> {
    if !is_worker() {
        return Ok(());
    }
    // Launched off the compositor thread, which starts its loop meanwhile.
    std::thread::Builder::new()
        .name("app-launch".into())
        .spawn(|| {
            let result = start_application_inner();
            // The supervisor learns the outcome, and why startup failed, over a
            // channel the application cannot reach.
            let reported = report_startup(result.as_ref().copied().map_err(String::as_str));
            if let Err(error) = result.and(reported) {
                eprintln!("Application startup failed: {error}");
                unsafe {
                    libc::kill(libc::getpid(), libc::SIGTERM);
                }
            }
        })
        .map_err(|e| e.to_string())?;
    Ok(())
}

fn start_application_inner() -> Result<(), String> {
    let Some(launch) = launch() else {
        return Ok(());
    };
    let session = crate::apps::native::session_environment();
    // IVNC_HOME is the worker's private state; the app HOME is in the launch.
    let home = launch
        .env
        .iter()
        .find(|(k, _)| k == "HOME")
        .map(|(_, v)| Path::new(v))
        .ok_or("Missing application HOME")?;
    crate::apps::launch::validate_session(home, &session).map_err(String::from)?;
    // The worker's own helpers are not part of the application's process tree.
    let profile_homes =
        crate::shell_profile::app_profile_homes(launch.profile_home.as_deref(), &home);
    let mut command = crate::apps::native::application_command(
        &launch.app,
        launch.env.iter().cloned(),
        session,
        profile_homes,
    )
    .map_err(String::from)?;
    // Only the reaper writes to this channel. The application writes directly
    // to its own file, so its output cannot fill a pipe or delay readiness.
    command.arg("--report-exit").stdout(Stdio::piped());
    let mut child = command
        .spawn()
        .map_err(|e| format!("Cannot launch application: {e}"))?;
    std::thread::spawn(move || {
        let result = child.wait();
        if let Err(error) = save_exit(
            &launch.root,
            &launch.generation,
            child.stdout.take().unwrap(),
            WINDOW_SEEN.load(std::sync::atomic::Ordering::Relaxed),
        ) {
            eprintln!("Cannot save application exit: {error}");
        }
        if !result.is_ok_and(|s| s.success()) {
            APPLICATION_FAILED.store(true, std::sync::atomic::Ordering::SeqCst);
        }
        unsafe {
            libc::kill(libc::getpid(), libc::SIGTERM);
        }
    });
    Ok(())
}

/// How long descendants that left the application's process group get after a
/// termination request before the reaper kills them. It is shorter than the
/// grace period of whoever stops the group, since that ends with killing the
/// group, reaper included.
const REAP_GRACE: Duration = Duration::from_secs(2);

/// Runs an application command as a child subreaper and returns once the
/// command and every process it left behind have exited. The reaper must be the
/// only thread of its process.
///
/// A termination request does not end the reaper early, which would make an
/// application that is still exiting look stopped. Whoever stops the
/// application signals its whole process group, so the reaper passes the
/// request on only to descendants outside that group: some applications, like
/// Chrome, give up a graceful exit on a second request.
pub fn reap(command: Vec<std::ffi::OsString>) -> i32 {
    use std::os::unix::process::CommandExt;
    if unsafe { libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0) } != 0 {
        eprintln!("Cannot track application processes");
        return 1;
    }
    let Some((program, args)) = command.split_first() else {
        return 2;
    };
    let report = program == "--ivnc-launch-plan" && args.len() == 2 && args[1] == "--report-exit";
    let mut plan: Option<crate::apps::compat::Plan> = if program == "--ivnc-launch-plan" {
        match args
            .first()
            .and_then(|s| s.to_str())
            .and_then(|s| serde_json::from_str(s).ok())
        {
            Some(plan) if args.len() == 1 || report => Some(plan),
            _ => {
                eprintln!("Invalid application launch plan");
                return 2;
            }
        }
    } else {
        None
    };
    if let Some(plan) = &plan {
        plan.write_report();
    }
    let output = if report {
        let Some(path) = plan.as_ref().and_then(|p| p.diagnostic_log.as_deref()) else {
            return 2;
        };
        match append_log(path) {
            Ok(file) => Some(file),
            Err(e) => {
                eprintln!("Cannot open application log: {e}");
                return 1;
            }
        }
    } else {
        None
    };
    let cursor = plan
        .as_ref()
        .and_then(|p| p.diagnostic_log.clone())
        .map(crate::apps::launch::LogCursor::new);
    let spawn = |plan: &Option<crate::apps::compat::Plan>| -> std::io::Result<_> {
        let mut command = match plan {
            Some(plan) => plan.command(),
            None => {
                let mut c = Command::new(program);
                c.args(args);
                c
            }
        };
        if let Some(log) = &output {
            command.stdout(log.try_clone()?).stderr(log.try_clone()?);
        }
        unsafe {
            command.pre_exec(|| {
                let mut empty: libc::sigset_t = std::mem::zeroed();
                libc::sigemptyset(&mut empty);
                if libc::sigprocmask(libc::SIG_SETMASK, &empty, std::ptr::null_mut()) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        command.spawn().map(|child| child.id() as i32)
    };
    // Taken synchronously below; the application starts with an empty mask.
    let mut signals: libc::sigset_t = unsafe { std::mem::zeroed() };
    unsafe {
        libc::sigemptyset(&mut signals);
        for signal in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP, libc::SIGCHLD] {
            libc::sigaddset(&mut signals, signal);
        }
        libc::sigprocmask(libc::SIG_BLOCK, &signals, std::ptr::null_mut());
    }
    let mut leader = match spawn(&plan) {
        Ok(pid) => pid,
        Err(e) => {
            eprintln!("Cannot launch application: {e}");
            return 1;
        }
    };
    let mut leader_status = None;
    let group = unsafe { libc::getpgrp() };
    let termination_pending = || unsafe {
        let mut pending: libc::sigset_t = std::mem::zeroed();
        libc::sigpending(&mut pending);
        [libc::SIGTERM, libc::SIGINT, libc::SIGHUP]
            .iter()
            .any(|s| libc::sigismember(&pending, *s) == 1)
    };
    let mut deadline: Option<Instant> = None;
    let mut terminating = false;
    let started = Instant::now();
    'running: loop {
        loop {
            let mut status = 0;
            match unsafe { libc::waitpid(-1, &mut status, libc::WNOHANG) } {
                0 => break,
                -1 if std::io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) => {}
                -1 => {
                    if !terminating && !termination_pending() {
                        if let (Some(plan), Some(cursor)) = (&mut plan, &cursor) {
                            if plan.retry(&cursor.read().unwrap_or_default(), started.elapsed()) {
                                if termination_pending() {
                                    return 0;
                                }
                                if let Some(mut log) = output.as_ref() {
                                    let _ =
                                        writeln!(log, "\n{}", crate::apps::compat::RETRY_MARKER);
                                } else {
                                    eprintln!("{}", crate::apps::compat::RETRY_MARKER);
                                }
                                plan.write_report();
                                leader = match spawn(&Some(plan.clone())) {
                                    Ok(pid) => pid,
                                    Err(error) => {
                                        eprintln!("Cannot launch application: {error}");
                                        return 1;
                                    }
                                };
                                leader_status = None;
                                continue 'running;
                            }
                        }
                        if let Some(raw) = leader_status {
                            if report {
                                let mut stdout = std::io::stdout().lock();
                                let _ = stdout
                                    .write_all(&i32::to_ne_bytes(raw))
                                    .and_then(|_| stdout.flush());
                            }
                            return i32::from(raw != 0);
                        }
                    }
                    return 0;
                }
                // Helpers may exit with errors during a normal close.
                pid if pid == leader => leader_status = Some(status),
                _ => {}
            }
        }
        if deadline.is_some_and(|d| Instant::now() >= d) {
            signal_descendants(group, libc::SIGKILL);
            deadline = None;
        }
        let timeout = deadline.map(|d| {
            let left = d.saturating_duration_since(Instant::now());
            libc::timespec {
                tv_sec: left.as_secs() as libc::time_t,
                tv_nsec: left.subsec_nanos() as libc::c_long,
            }
        });
        let signal = unsafe {
            libc::sigtimedwait(
                &signals,
                std::ptr::null_mut(),
                timeout.as_ref().map_or(std::ptr::null(), |t| t as *const _),
            )
        };
        if !terminating && matches!(signal, libc::SIGTERM | libc::SIGINT | libc::SIGHUP) {
            terminating = true;
            signal_descendants(group, signal);
            deadline = Some(Instant::now() + REAP_GRACE);
        }
    }
}

/// Signals this process's descendants outside its process `group`.
fn signal_descendants(group: libc::pid_t, signal: libc::c_int) {
    // Parent and process group of every process, from /proc/<pid>/stat.
    let processes: Vec<(libc::pid_t, libc::pid_t, libc::pid_t)> = fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            let pid = entry.ok()?.file_name().to_str()?.parse().ok()?;
            let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
            let mut fields = stat.rsplit_once(')')?.1.split_whitespace().skip(1);
            Some((
                pid,
                fields.next()?.parse().ok()?,
                fields.next()?.parse().ok()?,
            ))
        })
        .collect();
    let mut parents = vec![unsafe { libc::getpid() }];
    while let Some(parent) = parents.pop() {
        for &(pid, ppid, pgrp) in &processes {
            if ppid == parent {
                parents.push(pid);
                if pgrp != group {
                    unsafe { libc::kill(pid, signal) };
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_pulseaudio_keeps_apps_isolated_and_disables_audio() {
        // Isolate changes to the worker's environment from parallel tests.
        if let Some(dir) = std::env::var_os("IVNC_TEST_PRIVATE_AUDIO") {
            let mut config = Config::default();
            config.audio.enabled = true;
            config.uplink.enabled = true;
            config.uplink.microphone = true;
            start_private_audio(Path::new(&dir), &mut config).unwrap();
            assert!(!config.audio.enabled && !config.uplink.microphone);
            assert_eq!(
                std::env::var("PULSE_SERVER").unwrap(),
                format!("unix:{}/pulse.sock", Path::new(&dir).display())
            );
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let status = Command::new(std::env::current_exe().unwrap())
            .arg("--exact")
            .arg("remote::worker::tests::missing_pulseaudio_keeps_apps_isolated_and_disables_audio")
            .env("IVNC_TEST_PRIVATE_AUDIO", dir.path())
            .env("PATH", dir.path())
            .env("PULSE_SERVER", "unix:/host")
            .status()
            .unwrap();
        assert!(status.success());
    }

    // Re-exec the test binary. A fork of the parallel test runner can inherit
    // locks held by other tests, including the lock on stdout.
    fn reaper_process(home: &Path, args: &[&str]) -> std::process::Output {
        use std::os::unix::process::CommandExt;
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.args([
            "--exact",
            "remote::worker::tests::reaper_child",
            "--test-threads=1",
        ])
        .current_dir(home)
        .env_clear()
        .env("HOME", home)
        .env("PATH", "/usr/bin:/bin")
        .env("LC_ALL", "C")
        .env("IVNC_TEST_REAPER", serde_json::to_string(args).unwrap())
        .stdout(Stdio::null());
        unsafe {
            cmd.pre_exec(|| {
                // Only the reaper's sigtimedwait may consume SIGCHLD, even if
                // the test harness starts another thread.
                let mut mask = std::mem::zeroed();
                libc::sigemptyset(&mut mask);
                libc::sigaddset(&mut mask, libc::SIGCHLD);
                if libc::sigprocmask(libc::SIG_BLOCK, &mask, std::ptr::null_mut()) != 0
                    || libc::setsid() < 0
                {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        cmd.output().unwrap()
    }

    #[test]
    fn reaper_child() {
        if let Ok(args) = std::env::var("IVNC_TEST_REAPER") {
            let args: Vec<String> = serde_json::from_str(&args).unwrap();
            // Keep the test harness's stdout out of the binary report.
            assert_eq!(unsafe { libc::dup2(2, 1) }, 1);
            std::process::exit(reap(args.into_iter().map(Into::into).collect()));
        }
    }

    // Run the real reaper and shell in isolation, with the same private status
    // channel and log paths as the worker. No compositor or server is needed.
    fn run_command(root: &Path, command: &str, seen: bool) -> Option<crate::apps::error::ApiError> {
        use crate::apps::{compat, launch::LogCursor};
        let log = root.join("app.log");
        start_log(&log).unwrap();
        let cursor = LogCursor::new(log.clone());
        let mut app = ManagedApp::for_test("fixture", AppType::DesktopApp);
        app.exec_command = Some(command.to_owned());
        let mut plan = compat::plan(&app, &Default::default(), 1000).unwrap();
        plan.diagnostic_log = Some(log);
        plan.profile_homes = vec![root.to_owned()];
        let result = reaper_process(
            root,
            &[
                "--ivnc-launch-plan",
                &serde_json::to_string(&plan).unwrap(),
                "--report-exit",
            ],
        );
        assert_eq!(result.stderr.len(), 4, "{result:?}");
        save_exit(root, &plan.generation, &result.stderr[..], seen).unwrap();
        let (status, window) = application_exit(root, &plan.generation).unwrap();
        assert_eq!(status.success(), result.status.success());
        assert!(application_exit(root, "previous").is_none());
        cursor.exited(status, window)
    }

    #[test]
    fn reaper_preserves_real_shell_failures_and_a_fast_window_close() {
        let dir = tempfile::tempdir().unwrap();
        let run = |s: &str| run_command(dir.path(), s, false).unwrap();
        let expected = run("gedti");
        assert_eq!(expected.code, "desktop_command_not_found");
        assert_eq!(expected.params["command"], "gedti");
        for _ in 1..20 {
            assert_eq!(run("gedti").body(), expected.body());
        }
        let missing = run("/opt/none/app");
        assert_eq!(missing.code, expected.code);
        assert_eq!(missing.params["command"], "/opt/none/app");
        let path = dir.path().join("no execute");
        fs::write(&path, "exit 0").unwrap();
        let denied = run(&format!("'{}'", path.display()));
        assert_eq!(denied.code, "desktop_not_executable");
        assert_eq!(denied.params["command"], path.to_str().unwrap());
        let wrapped = run("sh -c 'missing-inner'");
        assert_eq!(wrapped.params["command"], "missing-inner");
        let opaque = run("sh -c 'exit 127'");
        assert_eq!(opaque.code, "desktop_exit");
        assert_eq!(opaque.params["exit_code"], 127);
        assert!(!opaque.params.contains_key("detail"));
        let failed = run("echo stdout; echo 'cannot read config.json' >&2; exit 3");
        assert_eq!(failed.params["exit_code"], 3);
        assert_eq!(failed.params["detail"], "cannot read config.json");
        assert_eq!(run("kill -KILL $$").params["signal"], "SIGKILL");
        assert_eq!(run("true").code, "desktop_no_window");
        assert_eq!(run("echo 'finished'").params["detail"], "finished");
        assert!(run_command(dir.path(), "echo 'cannot open display'", true).is_none());
        let log = fs::read_to_string(dir.path().join("app.log")).unwrap();
        assert!(log.contains("stdout\ncannot read config.json\n"));
        assert_eq!(log.matches("gedti: command not found").count(), 20);
    }

    #[test]
    fn large_binary_output_bypasses_the_status_pipe_and_rotates_next_start() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("app.log");
        let error = run_command(
            dir.path(),
            "head -c 52428800 /dev/zero; printf '\\377done'; exec sh -c 'exit 4'",
            true,
        )
        .unwrap();
        assert_eq!(error.params["exit_code"], 4);
        assert_eq!(error.params["detail"], "�done");
        let size = fs::metadata(&log).unwrap().len();
        assert!(size >= 50 * 1024 * 1024);
        assert!(crate::apps::launch::read_tail(&log).unwrap().len() <= 65536 + 2);
        start_log(&log).unwrap();
        assert_eq!(
            fs::metadata(dir.path().join("app.log.1")).unwrap().len(),
            size
        );
        let marker = fs::read_to_string(&log).unwrap();
        assert!(marker.starts_with(crate::apps::launch::START_MARKER));
        assert_eq!(marker.lines().count(), 1);
        assert!(!crate::apps::launch::has_output(&marker));
    }

    #[test]
    fn reaper_distinguishes_a_normal_close_from_a_failed_command() {
        for (cmd, expected) in [("exit 0", 0), ("exit 3", 1), ("kill -KILL $$", 1)] {
            let result = reaper_process(Path::new("/"), &["sh", "-c", cmd]);
            assert_eq!(result.status.code(), Some(expected));
        }
    }

    #[test]
    fn runtimes_inherit_the_environment_but_not_the_session() {
        assert!(session_env("WAYLAND_DISPLAY") && session_env("XDG_RUNTIME_DIR"));
        assert!(session_env("PULSE_SERVER") && session_env("DBUS_SESSION_BUS_ADDRESS"));
        assert!(session_env("IVNC_HOME") && session_env("IVNC_PROXY_PANEL_ENABLED"));
        assert!(!session_env("http_proxy") && !session_env("LANG") && !session_env("PATH"));
    }

    #[tokio::test]
    async fn bus_lifetime_follows_worker_exit_and_failed_start() {
        if Command::new("dbus-daemon")
            .arg("--version")
            .output()
            .is_err()
        {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let mut term =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).unwrap();
        for script in [None, Some("exit 0"), Some("exit 1"), Some("kill -KILL $$")] {
            let (manager, _peer) = tokio::net::UnixStream::pair().unwrap();
            let (bus, _) = super::super::notifications::start(dir.path(), manager, "dbus-daemon")
                .await
                .unwrap();
            let pid = bus.daemon.id().unwrap() as i32;
            assert!(dir.path().join("bus").exists());
            if let Some(script) = script {
                // Exercise the real supervisor wait path with a disposable
                // child instead of starting iVnc or a compositor.
                let runtime = Runtime {
                    root: dir.path().into(),
                    child: tokio::process::Command::new("sh")
                        .args(["-c", script])
                        .spawn()
                        .unwrap(),
                    _bus: Some(bus),
                };
                let stop = runtime.run(unsafe { libc::getppid() }, &mut term).await;
                assert_eq!(matches!(stop, Stop::Ended(Ok(()))), script == "exit 0");
            } else {
                drop(bus);
            }
            assert!(!dir.path().join("bus").exists());
            // The supervisor reaps the group. Here only wait for our own child.
            tokio::time::timeout(Duration::from_secs(2), async {
                while unsafe { libc::waitpid(pid, std::ptr::null_mut(), libc::WNOHANG) } == 0 {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .unwrap();
            assert_ne!(unsafe { libc::kill(pid, 0) }, 0);
        }
    }

    fn test_launch(root: &Path) -> Launch {
        Launch {
            app: ManagedApp::for_test("app", AppType::DesktopApp),
            config: Config::default(),
            root: root.to_owned(),
            generation: super::super::token(),
            verbose: false,
            env: Vec::new(),
            profile_home: Some(PathBuf::from("/home/user")),
        }
    }

    #[test]
    fn launch_description_is_removed_once_read() {
        let root = std::env::temp_dir().join(format!("ivnc-launch-{}", super::super::token()));
        fs::create_dir_all(&root).unwrap();
        let path = root.join("launch.json");
        let launch = test_launch(&root);
        private_write(&path, &serde_json::to_vec(&launch).unwrap()).unwrap();
        assert_eq!(read_launch(&path).unwrap().generation, launch.generation);
        assert!(!path.exists());
        assert!(read_launch(&path).is_err());
        fs::remove_dir_all(root).unwrap();
    }

    // Re-exec only the test harness, with the real descriptor handoff and
    // launch description. Closing stdin lets the test end the web service.
    fn test_worker(root: &Path, mode: &str) -> (tokio::process::Child, OwnedFd, u16) {
        let mut launch = test_launch(root);
        launch.config.audio.enabled = false;
        launch.config.uplink.enabled = false;
        launch.config.input.upload_dir = root.to_string_lossy().into_owned();
        let (read, write) = pipe().unwrap();
        let (ready, report) = pipe().unwrap();
        let mut cmd = tokio::process::Command::new(std::env::current_exe().unwrap());
        cmd.args([
            "--exact",
            "remote::worker::tests::worker_child",
            "--nocapture",
        ])
        .env("IVNC_TEST_WORKER", mode)
        .env(
            "IVNC_TEST_LAUNCH",
            format!("/proc/self/fd/{}", read.as_raw_fd()),
        )
        .env("XDG_RUNTIME_DIR", root)
        .env(READY_FD, report.as_raw_fd().to_string())
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(open_log(&root.join("runtime.log")).unwrap())
        .kill_on_drop(true);
        let child = spawn_worker(
            cmd,
            vec![read.as_raw_fd(), report.as_raw_fd()],
            &mut launch.config,
        )
        .unwrap();
        drop((read, report));
        serde_json::to_writer(fs::File::from(write), &(&launch, Vec::<RawFd>::new())).unwrap();
        (child, ready, launch.config.http.port)
    }

    #[test]
    fn worker_child() {
        use std::sync::{
            atomic::{AtomicBool, Ordering},
            Arc,
        };
        use tokio::io::AsyncReadExt;

        let Ok(mode) = std::env::var("IVNC_TEST_WORKER") else {
            return;
        };
        if mode == "missing" {
            std::env::remove_var(HTTP_FD);
        }
        let path = std::env::var("IVNC_TEST_LAUNCH").unwrap();
        let (config, listener) = prepare(Path::new(&path)).unwrap_or_else(|e| {
            eprintln!("{e}");
            std::process::exit(1)
        });
        assert_eq!(listener.local_addr().unwrap().port(), config.http.port);
        assert!(std::env::var_os(HTTP_FD).is_none());
        assert!(rustix::io::fcntl_getfd(&listener)
            .unwrap()
            .contains(rustix::io::FdFlags::CLOEXEC));
        assert!(rustix::fs::fcntl_getfl(&listener)
            .unwrap()
            .contains(rustix::fs::OFlags::NONBLOCK));
        assert!(Command::new("sh")
            .args([
                "-c",
                &format!("test ! -e /proc/self/fd/{}", listener.as_raw_fd())
            ])
            .status()
            .unwrap()
            .success());

        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let listener = tokio::net::TcpListener::from_std(listener).unwrap();
            let running = Arc::new(AtomicBool::new(true));
            let flag = running.clone();
            report_startup(Ok(())).unwrap();
            let service = tokio::spawn(async move {
                if mode == "panic" {
                    panic!("test server panic");
                }
                if mode == "late" || mode == "shutdown" {
                    let app =
                        axum::Router::new().route("/health", axum::routing::get(|| async { "ok" }));
                    let mut stdin = tokio::io::stdin();
                    tokio::select! {
                        _ = axum::serve(listener, app) => panic!("server stopped"),
                        _ = stdin.read_u8() => {}
                    }
                    if mode == "shutdown" {
                        flag.store(false, Ordering::SeqCst);
                    }
                }
                Err("test server error".into())
            });
            watch_web_service(service, running.clone()).await;
            assert!(!running.load(Ordering::SeqCst));
        });
        std::process::exit(i32::from(application_failed()));
    }

    fn assert_refused(port: u16) {
        assert_ne!(port, 0);
        let error = std::net::TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::ConnectionRefused);
    }

    #[tokio::test]
    async fn concurrent_workers_keep_distinct_listeners_until_exit() {
        let dir = tempfile::tempdir().unwrap();
        let (mut first, ready, port) = test_worker(dir.path(), "shutdown");
        let (mut second, other_ready, other_port) = test_worker(dir.path(), "late");
        assert_ne!(port, other_port);
        // Child::wait closes stdin unless the test takes it first.
        let stop_first = first.stdin.take();
        let stop_second = second.stdin.take();
        assert!(wait_for_worker(&mut first, ready, port).await.unwrap());
        assert!(wait_for_worker(&mut second, other_ready, other_port)
            .await
            .unwrap());
        for (mut child, stop, port, code) in [
            (first, stop_first, port, 0),
            (second, stop_second, other_port, 1),
        ] {
            drop(stop);
            assert_eq!(child.wait().await.unwrap().code(), Some(code));
            assert_refused(port);
        }
        let log = fs::read_to_string(dir.path().join("runtime.log")).unwrap();
        assert_eq!(log.matches("test server error").count(), 1);
        assert!(failure(dir.path()).is_none());
    }

    #[tokio::test]
    async fn worker_startup_reports_listener_and_service_failures_even_after_app_ready() {
        for (mode, reason) in [
            ("missing", HTTP_FD),
            ("error", "test server error"),
            ("panic", "test server panic"),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let log = dir.path().join("app.log");
            let (mut child, ready, port) = test_worker(dir.path(), mode);
            let message = wait_for_worker(&mut child, ready, port).await.unwrap_err();
            assert_eq!(child.wait().await.unwrap().code(), Some(1));
            assert!(message.contains(reason), "{message}");
            record_failure(dir.path(), &log, &message);
            assert_eq!(failure(dir.path()).unwrap().message, message);
            assert!(fs::read_to_string(log).unwrap().contains(reason));
            assert_refused(port);
        }
    }

    #[tokio::test]
    async fn failed_spawn_releases_the_listener_immediately() {
        // A concurrent fork in another test could briefly hold a copy until exec.
        if std::env::var_os("IVNC_TEST_FAILED_SPAWN").is_none() {
            let status = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "remote::worker::tests::failed_spawn_releases_the_listener_immediately",
                ])
                .env("IVNC_TEST_FAILED_SPAWN", "1")
                .status()
                .unwrap();
            assert!(status.success());
            return;
        }
        let mut config = Config::default();
        assert!(spawn_worker(
            tokio::process::Command::new("/dev/null"),
            vec![],
            &mut config
        )
        .is_err());
        assert_refused(config.http.port);
    }

    #[test]
    fn worker_rejects_non_sockets_connected_sockets_and_the_wrong_port() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let _peer = std::net::TcpStream::connect(addr).unwrap();
        let (connected, _) = listener.accept().unwrap();
        for fd in [pipe().unwrap().0, connected.into()] {
            assert!(http_listener(fd, addr.port())
                .unwrap_err()
                .contains("listening TCP socket"));
        }
        assert!(http_listener(listener.into(), 0)
            .unwrap_err()
            .contains("127.0.0.1:0"));
    }

    #[tokio::test(start_paused = true)]
    async fn queued_probes_time_out_without_extending_startup() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (ready, _writer) = pipe().unwrap();
        let mut child = tokio::process::Command::new("sleep")
            .arg("30")
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let started = tokio::time::Instant::now();
        let result =
            wait_for_worker(&mut child, ready, listener.local_addr().unwrap().port()).await;
        assert_eq!(
            result.unwrap_err(),
            "Application worker did not become ready"
        );
        assert_eq!(started.elapsed().as_secs(), 60);
        child.kill().await.unwrap();
    }

    #[tokio::test]
    async fn a_pending_probe_cannot_hide_a_failure_or_an_early_clean_exit() {
        for close in [false, true] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let (read, write) = pipe().unwrap();
            let mut report = fs::File::from(write);
            let mut child = tokio::process::Command::new("cat")
                .stdin(Stdio::piped())
                .kill_on_drop(true)
                .spawn()
                .unwrap();
            let stdin = child.stdin.take();
            let port = listener.local_addr().unwrap().port();
            let mut start = std::pin::pin!(wait_for_worker(&mut child, read, port));
            let _unanswered = tokio::select! {
                connection = listener.accept() => connection.unwrap(),
                result = &mut start => panic!("premature result: {result:?}"),
            };
            report.write_all(b"ready\n").unwrap();
            if close {
                drop(stdin);
            } else {
                report.write_all(b"failed: HTTP failed\n").unwrap();
            }
            let result = tokio::time::timeout(Duration::from_millis(500), start)
                .await
                .unwrap();
            if close {
                assert_eq!(result, Ok(false));
            } else {
                assert_eq!(result.unwrap_err(), "HTTP failed");
            }
        }
    }

    #[test]
    fn logs_rotate_and_discard_planted_links() {
        let root = std::env::temp_dir().join(format!("ivnc-log-{}", super::super::token()));
        fs::create_dir_all(&root).unwrap();
        let log = root.join("app.log");
        std::os::unix::fs::symlink("/etc/passwd", &log).unwrap();
        open_log(&log).unwrap().write_all(b"one").unwrap();
        assert!(!fs::symlink_metadata(&log).unwrap().file_type().is_symlink());
        fs::write(&log, vec![0; LOG_LIMIT as usize + 1]).unwrap();
        open_log(&log).unwrap().write_all(b"two").unwrap();
        assert_eq!(fs::read(&log).unwrap(), b"two");
        assert!(root.join("app.log.1").exists());
        fs::remove_dir_all(root).unwrap();
    }
}
