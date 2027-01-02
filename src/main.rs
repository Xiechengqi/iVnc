//! iVnc - Main entry point
//!
//! Wayland compositor + WebRTC streaming using smithay and GStreamer.

pub mod agent;
mod apps;
mod args;
mod audio;
mod capabilities;
mod clipboard;
mod compositor;
mod config;
mod console_config;
mod display;
mod file_upload;
mod gstreamer;
mod input;
mod paths;
mod picture;
mod proxy_panel;
mod remote;
mod runtime_settings;
mod secrets;
mod shell_profile;
mod startup;
mod terminal;
mod transport;
mod uplink;
#[cfg(test)]
mod view_tests;
mod web;
mod web_app;
mod webrtc;

use ::gstreamer as gst;
use args::{Cli, Command, RunArgs};
use audio::{run_audio_capture, AudioConfig as RuntimeAudioConfig};
use base64::Engine;
#[cfg(test)]
use clap::Parser;
use compositor::{
    agent_seat::{
        AgentInjector, AgentPasteHandle, AgentSeat, HumanEventDecision, AGENT_PASTE_TIMEOUT,
    },
    coordinates::PointerPosition,
    observer::{SceneState, Staleness, TextFocus},
    Compositor, HeadlessBackend,
};
use config::Config;
use gstreamer::PipelineConfig;
use input::{keysym::keysym_to_keycode, repeat::KeyRepeats, InputEvent, InputEventData};
use log::{error, info, warn};
use picture::{Picture, Submission};
use smithay::reexports::wayland_server::Resource;
use std::env;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use web::shared::RenderState;
use webrtc::media_track::VideoPlan;
use webrtc::SessionManager;

const VIEWER_QUIET_IDLE_AFTER: Duration = Duration::from_secs(30);
const OBSERVER_FRAME_INTERVAL: Duration = Duration::from_millis(33);
/// A client that starts painting again may commit an empty buffer first.
const OBSERVER_FIRST_FRAME_DELAY: Duration = Duration::from_millis(100);
const OBSERVER_FIRST_FRAME_TIMEOUT: Duration = Duration::from_millis(150);
/// Observing without viewers has no frame sleep to pace the loop.
const OBSERVER_DISPATCH_TIMEOUT: Duration = Duration::from_millis(5);

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

/// Look up a .desktop file whose StartupWMClass matches the given app_id,
/// and return its Name= value. Returns None if no match found.
fn resolve_display_name(app_id: &str) -> Option<String> {
    if app_id.is_empty() {
        return None;
    }

    let apps_dir = crate::paths::applications_dir();
    let entries = std::fs::read_dir(&apps_dir).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("desktop") {
            continue;
        }
        let content = std::fs::read_to_string(&path).ok()?;
        let mut name = None;
        let mut wm_class = None;
        for line in content.lines() {
            if let Some(v) = line.strip_prefix("Name=") {
                name = Some(v.to_string());
            } else if let Some(v) = line.strip_prefix("StartupWMClass=") {
                wm_class = Some(v.to_string());
            }
        }
        if wm_class.as_deref() == Some(app_id) {
            return name;
        }
    }
    None
}

/// Ensure PulseAudio daemon is running so audio capture can connect.
/// If not running, starts it with `--exit-idle-time=-1` to keep it alive.
#[cfg(feature = "pulseaudio")]
fn ensure_pulseaudio() {
    use std::process::Command;

    // Independent apps need the executable even when the desktop connects
    // to an existing server (including PipeWire-Pulse).
    match Command::new("pulseaudio").arg("--check").status() {
        Ok(s) if s.success() => {
            info!("PulseAudio already running");
            return;
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            warn!("{}", startup::message(None, None, false));
            return;
        }
        _ if std::env::var_os("PULSE_SERVER").is_some() => return,
        _ => {}
    }

    info!("PulseAudio not running, starting daemon...");
    match Command::new("pulseaudio")
        .args(["--start", "--exit-idle-time=-1"])
        .status()
    {
        Ok(s) if s.success() => info!("PulseAudio daemon started"),
        Ok(s) => warn!("PulseAudio start exited with: {}", s),
        Err(e) => warn!("Failed to start PulseAudio: {}", e),
    }
}

fn main() {
    // Handle private child modes before the CLI or the server initializes.
    // GTK must run on the web app process's main thread.
    let mut child_args = std::env::args_os().skip(1);
    let web = match child_args.next().as_deref().and_then(|s| s.to_str()) {
        Some("--app-reaper") => std::process::exit(remote::worker::reap(child_args.collect())),
        Some("--check-webkit") => Some(web_app::check()),
        Some("--web-app") => {
            let url = child_args.next();
            Some(web_app::run(
                url.as_deref().and_then(|s| s.to_str()).unwrap_or_default(),
            ))
        }
        _ => None,
    };
    if let Some(result) = web {
        if let Err(error) = result {
            eprintln!("[iVnc] {error}");
            std::process::exit(1);
        }
        return;
    }
    let cli = Cli::parse_startup(env::args_os().collect());

    if let Some(Command::Market(args::MarketCommand::Check { path })) = &cli.command {
        if let Err(error) = apps::check_market(path) {
            eprintln!("{error}");
            std::process::exit(1);
        }
        return;
    }

    // Handle `ivnc env` subcommand early (no compositor needed)
    if let Some(Command::Env) = &cli.command {
        handle_env_command();
        return;
    }

    // Extract RunArgs: from `ivnc run ...` or bare `ivnc ...`
    let args = match cli.command {
        Some(Command::Run(a)) => a,
        _ => cli.run_args,
    };

    if let Some(path) = &args.app_supervisor {
        let runtime = tokio::runtime::Runtime::new().expect("supervisor runtime");
        if let Err(error) = runtime.block_on(remote::worker::supervise(path)) {
            eprintln!("Application runtime failed: {error}");
            std::process::exit(1);
        }
        return;
    }
    let worker_config = args.app_worker.as_ref().map(|path| {
        remote::worker::prepare(path).unwrap_or_else(|e| {
            eprintln!("Application runtime failed: {e}");
            std::process::exit(1)
        })
    });
    let log_level = if args.verbose { "debug" } else { "info" };
    env_logger::Builder::new()
        .parse_filters(&format!(
            "ivnc={},smithay={},str0m=warn,webrtc=warn,webrtc_ice=warn",
            log_level, log_level
        ))
        .init();

    if let Err(e) = start(args, worker_config) {
        if e.is::<startup::Diagnostic>() {
            eprintln!("{e}");
        } else {
            eprintln!("Fatal error: {}", e.to_string().trim_end());
        }
        std::process::exit(1);
    }
    if remote::worker::application_failed() {
        std::process::exit(1);
    }
}

fn self_test_dir() -> std::io::Result<tempfile::TempDir> {
    let root = paths::self_test_environment(|key, value| match value {
        Some(path) => env::set_var(key, path),
        None => env::remove_var(key),
    })?;

    // Release builds abort on panic, bypassing TempDir's destructor.
    let path = root.path().to_owned();
    std::panic::set_hook(Box::new(move |panic| {
        let _ = std::fs::remove_dir_all(&path);
        eprintln!("{panic}");
        std::process::exit(1);
    }));
    // A Tokio timeout cannot interrupt synchronous config, Wayland or GStreamer startup.
    let path = root.path().to_owned();
    std::thread::Builder::new().spawn(move || {
        std::thread::sleep(Duration::from_secs(20));
        let _ = std::fs::remove_dir_all(path);
        eprintln!("启动自检超时（20 秒）");
        std::process::exit(1);
    })?;
    Ok(root)
}

fn start(
    args: RunArgs,
    worker: Option<(Config, std::net::TcpListener)>,
) -> Result<(), Box<dyn std::error::Error>> {
    let (worker_config, listener) = worker.unzip();
    let _isolation = args.self_test.then(self_test_dir).transpose()?;
    if worker_config.is_none() {
        agent::trace::init();
    }

    let mut config = worker_config
        .clone()
        .map(Ok)
        .unwrap_or_else(|| args.load_config())
        .map_err(|e| format!("Failed to load config: {e}"))?;

    if worker_config.is_none() {
        apply_cli_overrides(&mut config, &args);
    }
    startup::check_runtime_deps(config.webrtc.video_codec, args.self_test)?;
    info!("ivnc v{} starting", env!("CARGO_PKG_VERSION"));
    if worker_config.is_none() && !args.self_test {
        uplink::devices::configure(&mut config.uplink);
    }
    shell_profile::configure(&config);

    config
        .validate()
        .map_err(|e| format!("Invalid configuration: {e}"))?;
    let width = config.display.width;
    let height = config.display.height;
    info!("Display: {}x{}", width, height);
    info!(
        "Codec: {:?}, Bitrate: {} kbps",
        config.webrtc.video_codec, config.webrtc.video_bitrate
    );

    let runtime_settings = Arc::new(runtime_settings::RuntimeSettings::new(&config));
    let (input_tx, input_rx) = mpsc::unbounded_channel::<InputEventData>();
    let ui_config = config::ui::UiConfig::from_env(&config);

    display::initial_desktop(&config, &ui_config)
        .map_err(|e| format!("Invalid desktop dimensions: {e}"))?;
    let saved_runtime = console_config::load().runtime;
    if let Some(v) = saved_runtime.target_fps {
        runtime_settings.set_target_fps(v);
    }
    if let Some(v) = saved_runtime.video_bitrate_kbps {
        runtime_settings.set_video_bitrate_kbps(v);
    }
    if let Some(v) = saved_runtime.audio_bitrate {
        runtime_settings.set_audio_bitrate(v);
    }
    if let Some(v) = saved_runtime.keyframe_interval {
        runtime_settings.set_keyframe_interval(v);
    }
    if worker_config.is_none() {
        if let Some(v) = saved_runtime.binary_clipboard_enabled {
            runtime_settings.set_binary_clipboard_enabled(v);
        }
    }
    remote::worker::set_parent_config(config.clone(), runtime_settings.clone());
    let shared_state = Arc::new(web::SharedState::new(
        config.clone(),
        ui_config,
        input_tx.clone(),
        runtime_settings.clone(),
        args.proxy_ip,
        args.proxy_autostart,
    ));

    run(
        config,
        shared_state,
        runtime_settings,
        input_rx,
        args.self_test,
        listener,
    )
}

fn run(
    config: Config,
    shared_state: Arc<web::SharedState>,
    runtime_settings: Arc<runtime_settings::RuntimeSettings>,
    mut input_rx: mpsc::UnboundedReceiver<InputEventData>,
    self_test: bool,
    listener: Option<std::net::TcpListener>,
) -> Result<(), Box<dyn std::error::Error>> {
    let (width, height) = shared_state.display_size();
    let (encoded_width, encoded_height, initial_fps, initial_bitrate) =
        shared_state.video_parameters(width, height);
    shared_state
        .display
        .set_encoded(display::Size::new(encoded_width, encoded_height));
    let running = Arc::new(AtomicBool::new(true));
    shared_state.set_shutdown_flag(running.clone());

    use smithay::reexports::calloop::EventLoop;
    use smithay::reexports::wayland_server::Display;

    // All env::set_var calls below happen before any threads are spawned
    // (tokio runtime is created later). This is important because set_var
    // is not thread-safe.

    // Ensure XDG_RUNTIME_DIR is set (required for Wayland socket)
    if env::var("XDG_RUNTIME_DIR").is_err() {
        let dir = format!("/run/user/{}", unsafe { libc::getuid() });
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&dir)
            .map_err(|e| format!(
            "Cannot create {dir}: {e}. Set XDG_RUNTIME_DIR to a private directory owned by the running user (mode 0700), or use a service manager RuntimeDirectory."
        ))?;
        // Existing directories are validated below, never chmod'ed or taken over.
        env::set_var("XDG_RUNTIME_DIR", &dir);
        info!("Set XDG_RUNTIME_DIR={}", dir);
    }

    let xdg_dir = env::var("XDG_RUNTIME_DIR")?;
    apps::launch::validate_runtime(std::path::Path::new(&xdg_dir)).map_err(String::from)?;

    // Clean up wayland sockets: kill non-ivnc processes occupying them
    if !self_test {
        for i in 0..3 {
            let sock = format!("{}/wayland-{}", xdg_dir, i);
            let lock = format!("{}.lock", sock);
            if !std::path::Path::new(&sock).exists() {
                continue;
            }
            if std::os::unix::net::UnixStream::connect(&sock).is_err() {
                // Stale socket, just remove
                std::fs::remove_file(&sock).ok();
                std::fs::remove_file(&lock).ok();
                continue;
            }
            // Socket is alive — find and kill the non-ivnc listener
            if let Ok(output) = std::process::Command::new("fuser").arg(&sock).output() {
                let pids_str = String::from_utf8_lossy(&output.stdout);
                for token in pids_str.split_whitespace() {
                    let pid: i32 = match token.trim().parse() {
                        Ok(p) if p > 1 => p,
                        _ => continue,
                    };
                    // Check if it's our own process
                    if pid == std::process::id() as i32 {
                        continue;
                    }
                    // Read process name
                    let comm =
                        std::fs::read_to_string(format!("/proc/{}/comm", pid)).unwrap_or_default();
                    if comm.trim() == "ivnc" {
                        continue;
                    }
                    warn!(
                        "Terminating non-ivnc process {} ({}) occupying {}",
                        pid,
                        comm.trim(),
                        sock
                    );
                    unsafe {
                        libc::kill(pid, libc::SIGTERM);
                    }
                    std::thread::sleep(Duration::from_millis(500));
                    // If still alive after SIGTERM, force kill
                    if unsafe { libc::kill(pid, 0) } == 0 {
                        warn!(
                            "Process {} did not exit after SIGTERM, sending SIGKILL",
                            pid
                        );
                        unsafe {
                            libc::kill(pid, libc::SIGKILL);
                        }
                    }
                }
                std::thread::sleep(Duration::from_millis(200));
                std::fs::remove_file(&sock).ok();
                std::fs::remove_file(&lock).ok();
            }
        }
    }

    let mut event_loop: EventLoop<Compositor> = EventLoop::try_new()?;
    let display: Display<Compositor> = Display::new()?;
    let mut comp = Compositor::new(&mut event_loop, display);

    let initial = shared_state.display.snapshot();
    comp.device_fit = initial.fit.is_some();
    let mut backend = HeadlessBackend::new(width, height, initial.scale)?;
    let _output_global = backend
        .output()
        .create_global::<Compositor>(&comp.display_handle);
    comp.space.map_output(backend.output(), (0, 0));

    let socket_name = comp.socket_name.clone();
    if !self_test {
        env::set_var("WAYLAND_DISPLAY", &socket_name);
        // Disable GTK3 CSD via gtk3-nocsd (process-level env only)
        env::set_var("GTK_CSD", "0");
        let nocsd_lib = "/lib/x86_64-linux-gnu/libgtk3-nocsd.so.0";
        if std::path::Path::new(nocsd_lib).exists() {
            let existing = env::var("LD_PRELOAD").unwrap_or_default();
            if existing.is_empty() {
                env::set_var("LD_PRELOAD", nocsd_lib);
            } else {
                env::set_var("LD_PRELOAD", format!("{}:{}", existing, nocsd_lib));
            }
            info!("gtk3-nocsd enabled via LD_PRELOAD");
        }
        // Set up GTK CSS to hide headerbars on fullscreen windows only.
        // Dialogs are excluded so their controls (Open/Cancel buttons) stay visible.
        setup_gtk_css_env();
        write_env_file();
    }
    info!("Wayland socket: {:?}", socket_name);

    // GStreamer pipeline
    let pipeline_config = PipelineConfig {
        source_width: width,
        source_height: height,
        width: encoded_width,
        height: encoded_height,
        framerate: initial_fps,
        codec: config.webrtc.video_codec,
        bitrate: initial_bitrate,
        hardware_encoder: config.webrtc.hardware_encoder,
        keyframe_interval: runtime_settings.keyframe_interval(),
        latency_ms: config.webrtc.pipeline_latency_ms,
    };
    let mut pipeline = gstreamer::VideoPipeline::new(pipeline_config).map_err(|error| {
        if matches!(error, gstreamer::GstError::EncoderNotFound(_)) {
            startup::message(Some(""), Some(config.webrtc.video_codec), self_test)
        } else {
            Box::new(error) as Box<dyn std::error::Error>
        }
    })?;
    pipeline.start()?;
    info!(
        "GStreamer pipeline started (encoder: {})",
        pipeline.encoder_name()
    );

    // Tokio runtime for async services
    let tokio_rt = tokio::runtime::Runtime::new()?;
    if self_test {
        return tokio_rt.block_on(web::http_server::self_test_http(shared_state));
    }
    {
        let state = shared_state.clone();
        tokio_rt.spawn(async move {
            if tokio::signal::ctrl_c().await.is_ok() {
                info!("Ctrl+C received, shutting down gracefully");
                state.request_shutdown();
            }
        });
    }
    #[cfg(unix)]
    {
        let state = shared_state.clone();
        tokio_rt.spawn(async move {
            match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
                Ok(mut sigterm) => {
                    sigterm.recv().await;
                    info!("SIGTERM received, shutting down gracefully");
                    state.request_shutdown();
                }
                Err(err) => warn!("Failed to install SIGTERM handler: {}", err),
            }
        });
    }
    {
        let services = run_async_services(
            config.clone(),
            shared_state.clone(),
            runtime_settings.clone(),
            listener,
        );
        if remote::worker::is_worker() {
            let service = tokio_rt.spawn(services);
            tokio_rt.spawn(remote::worker::watch_web_service(service, running.clone()));
        } else {
            tokio_rt.spawn(async move {
                if let Err(e) = services.await {
                    error!("Async services error: {}", e);
                }
            });
        }
    }

    // Ensure PulseAudio is running (needed for audio capture)
    #[cfg(feature = "pulseaudio")]
    if config.audio.enabled && !remote::worker::is_worker() {
        ensure_pulseaudio();
    }

    let window_updates = remote::worker::launch().map(|launch| {
        remote::worker::window_updates(tokio_rt.handle(), &launch.root, &launch.generation)
    });
    remote::worker::start_application()?;

    // Audio capture thread
    if config.audio.enabled {
        info!(
            "Starting audio capture thread (rate={} ch={} bitrate={})",
            config.audio.sample_rate, config.audio.channels, config.audio.bitrate
        );
        let r = running.clone();
        let ac = config.audio.clone();
        let (audio_tx, mut audio_rx) = mpsc::channel(audio::AudioPacket::QUEUE_CAPACITY);
        let st = shared_state.clone();
        tokio_rt.spawn(async move {
            while let Some(pkt) = audio_rx.recv().await {
                st.broadcast_audio(pkt);
            }
        });
        std::thread::Builder::new()
            .name("audio-capture".into())
            .spawn(move || {
                info!("Audio capture thread started");
                let rt_audio = RuntimeAudioConfig {
                    sample_rate: ac.sample_rate,
                    channels: ac.channels,
                    bitrate: ac.bitrate,
                };
                match run_audio_capture(rt_audio, audio_tx, r) {
                    Ok(()) => info!("Audio capture thread exited normally"),
                    Err(e) => warn!("Audio capture ended with error: {}", e),
                }
            })?;
    } else {
        info!("Audio capture disabled in config");
    }

    // Main compositor loop
    let target_fps = shared_state.config.encoding.target_fps.max(1);
    let mut last_frame = Instant::now();
    let mut last_stats = Instant::now();
    let mut last_process_cpu_sample = read_process_cpu_ticks().map(|ticks| (Instant::now(), ticks));
    let mut frame_count: u64 = 0;
    let mut byte_count: u64 = 0;

    let mut render_frames: u64 = 0;
    let debug_video = log::log_enabled!(log::Level::Debug);
    let mut rtp = RtpOutput::default();
    let mut prev_window_count: usize = 0;
    let mut last_recovery = None;
    let mut rate_rebuild_at = Instant::now();
    let mut last_render = Instant::now();
    let mut prev_button_mask: u32 = 0;
    let mut key_repeats = KeyRepeats::default();
    let (disp_w, disp_h) = shared_state.display_size();
    let mut prev_cursor_pos = PointerPosition::new(disp_w, disp_h);
    let mut prev_cursor_message: String = "default".to_string();
    let mut prev_taskbar_json: String = String::new();
    let mut prev_text_input_message = String::new();
    let mut prev_dc_open_count: u64 = 0;
    let mut prev_apps_generation: u64 = 0;
    let mut render_state = RenderState::Active;
    let mut last_visual_activity_at = Instant::now();
    let mut video_update_retry_at = Instant::now();
    let mut observer_was_active = false;
    let mut observer_wait = None;
    let mut last_observer_frame = Instant::now() - OBSERVER_FRAME_INTERVAL;
    let agent_rx = shared_state
        .take_agent_receiver()
        .expect("agent receiver is taken only by the compositor loop");
    let mut agent_seat = AgentSeat::new(
        agent_rx,
        shared_state.human_input.clone(),
        shared_state.observer.clone(),
    );
    info!("Compositor loop starting at {} fps", target_fps);

    while running.load(Ordering::Relaxed) {
        let observer_active = shared_state.observer.is_active();
        let dispatch_state = desired_render_state(&shared_state, last_visual_activity_at);
        if observer_active && !observer_was_active {
            if dispatch_state == RenderState::Active {
                comp.needs_redraw = true;
            } else {
                // Idle clients may still be waiting for permission to paint.
                backend.send_frame_callbacks(&comp);
                comp.display_handle.flush_clients().ok();
                observer_wait = Some((Instant::now(), comp.window_content_seq.clone()));
            }
        } else if !observer_active {
            observer_wait = None;
        }
        observer_was_active = observer_active;
        let dispatch_timeout = if dispatch_state == RenderState::Active {
            Duration::from_millis(1)
        } else if observer_active {
            OBSERVER_DISPATCH_TIMEOUT
        } else {
            Duration::from_millis(50)
        };
        let binary_clipboard_enabled = shared_state.config.input.enable_clipboard
            && runtime_settings.binary_clipboard_enabled();
        if comp.binary_clipboard_enabled != binary_clipboard_enabled {
            comp.binary_clipboard_enabled = binary_clipboard_enabled;
            shared_state.send_text(clipboard::paste::capabilities_message(
                shared_state.config.input.enable_clipboard,
                binary_clipboard_enabled,
            ));
        }
        let now = Instant::now();
        let dispatch_timeout = comp
            .next_input_wakeup(now)
            .map_or(dispatch_timeout, |until| {
                dispatch_timeout.min(until.saturating_duration_since(now))
            });
        event_loop.dispatch(Some(dispatch_timeout), &mut comp)?;
        comp.clipboard_paste.poll(Instant::now());
        comp.space.refresh();
        comp.popups.cleanup();
        comp.finish_popup_grab();
        if comp.device_fit && comp.needs_redraw {
            comp.refresh_pointer(None);
        }
        comp.display_handle.flush_clients().ok();

        let had_input = {
            let mut injector = MainAgentInjector {
                state: &mut comp,
                backend: &mut backend,
                shared: &shared_state,
                source_width: pipeline.config().source_width,
                source_height: pipeline.config().source_height,
                prev_cursor_pos: &mut prev_cursor_pos,
            };
            drain_input_events(
                &mut input_rx,
                &mut injector,
                &shared_state,
                &mut prev_button_mask,
                &mut key_repeats,
                &mut agent_seat,
            )
        };
        if had_input {
            last_visual_activity_at = Instant::now();
        }
        {
            let mut injector = MainAgentInjector {
                state: &mut comp,
                backend: &mut backend,
                shared: &shared_state,
                source_width: pipeline.config().source_width,
                source_height: pipeline.config().source_height,
                prev_cursor_pos: &mut prev_cursor_pos,
            };
            agent_seat.service(&mut injector, Instant::now());
        }
        if comp.poll_sharp(&mut backend, Instant::now()) && shared_state.observer.is_active() {
            if let Some(pixels) = backend.render_frame(&mut comp) {
                shared_state.observer.redrawn(&pixels);
            }
        }
        comp.display_handle.flush_clients().ok(); // flush injected input events immediately

        let mut clipboard_contents = comp.read_clipboard();
        if let Some((revision, contents)) = &mut clipboard_contents {
            if !runtime_settings.binary_clipboard_enabled() {
                // Disabling sync may race a selection already being decoded.
                // Explain a removed image before sending any remaining text.
                if contents.iter().any(|(mime, _)| mime.starts_with("image/")) {
                    comp.clipboard_notice = Some((*revision, "disabled", true));
                }
                contents.retain(|(mime, _)| mime == "text/plain");
            }
        }
        if let Some((revision, status, image)) = comp.clipboard_notice.take() {
            if shared_state.config.input.enable_clipboard {
                shared_state.send_text(format!(
                    "clipboard_status,{}",
                    serde_json::json!({"revision":revision,"status":status,"image":image})
                ));
            }
        }
        if let Some((revision, contents)) = clipboard_contents {
            if shared_state.config.input.enable_clipboard {
                shared_state.set_clipboard_formats(contents, revision);
            }
        }

        // Named and SHM cursor changes share the browser's cursor protocol.
        if comp.cursor_dirty {
            comp.cursor_dirty = false;
            let message = comp.cursor_message();
            if message != prev_cursor_message {
                // A named cursor can change without an application repaint.
                comp.needs_redraw |= observer_active;
                shared_state.send_text(message.clone());
                prev_cursor_message = message;
                last_visual_activity_at = Instant::now();
            }
        }

        // Detect window changes and request keyframe so browsers can decode the new content
        let cur_window_count = comp.space.elements().count();
        if cur_window_count != prev_window_count {
            info!(
                "Window count changed: {} -> {}",
                prev_window_count, cur_window_count
            );
            prev_window_count = cur_window_count;
            backend.reset_damage();
            rtp.force_keyframe = true;
            comp.needs_redraw = true;
            comp.taskbar_dirty = true;
            last_visual_activity_at = Instant::now();
        }

        // Force taskbar resend when a new DataChannel opens
        // (receiver_count increases at subscribe time, before the DC is ready,
        //  so we use the datachannel_open_count which bumps on ChannelOpen)
        let cur_dc_open = shared_state.datachannel_open_count.load(Ordering::Relaxed);
        if comp.text_input.dirty || comp.taskbar_dirty || cur_dc_open > prev_dc_open_count {
            let message = comp.text_input_message();
            if message != prev_text_input_message || cur_dc_open > prev_dc_open_count {
                shared_state.send_text(message.clone());
                prev_text_input_message = message;
            }
            comp.text_input.dirty = false;
        }
        if cur_dc_open > prev_dc_open_count {
            prev_taskbar_json.clear();
            comp.taskbar_dirty = true;
            shared_state.send_text(prev_cursor_message.clone());
            last_visual_activity_at = Instant::now();
        }
        prev_dc_open_count = cur_dc_open;

        // Resend the taskbar when its application tabs change
        let cur_apps_generation = shared_state.apps_generation.load(Ordering::Relaxed);
        if cur_apps_generation != prev_apps_generation {
            prev_apps_generation = cur_apps_generation;
            comp.taskbar_dirty = true;
            last_visual_activity_at = Instant::now();
        }

        // Broadcast taskbar window list to frontend when dirty
        if comp.taskbar_dirty {
            comp.taskbar_dirty = false;
            let focused_wl = comp.seat.get_keyboard().and_then(|kb| kb.current_focus());
            if remote::worker::is_worker() {
                shared_state
                    .observer
                    .update_app_window(&comp, focused_wl.as_ref());
            }
            let mut windows_json = Vec::new();
            let snapshot = shared_state.taskbar_apps();
            let mut window_pids = std::collections::HashSet::new();
            for (idx, wl_surface) in comp.window_registry.iter().enumerate() {
                if comp.window_for_surface(wl_surface).is_none() {
                    continue;
                }
                let is_focused = focused_wl
                    .as_ref()
                    .map(|f| comp.root_window_surface(f) == *wl_surface)
                    .unwrap_or(false);
                let (title, app_id) =
                    smithay::wayland::compositor::with_states(wl_surface, |states| {
                        let data = states
                            .data_map
                            .get::<smithay::wayland::shell::xdg::XdgToplevelSurfaceData>()
                            .unwrap()
                            .lock()
                            .unwrap();
                        (
                            data.title.clone().unwrap_or_default(),
                            data.app_id.clone().unwrap_or_default(),
                        )
                    });
                if is_focused {
                    comp.focused_surface_id = Some(idx as u32);
                }
                let pid = wl_surface
                    .client()
                    .and_then(|c| c.get_credentials(&comp.display_handle).ok())
                    .map(|c| c.pid);
                window_pids.extend(pid);
                let managed_app_id = pid.and_then(|pid| snapshot.window_apps.get(&pid));
                let name = managed_app_id.and_then(|id| snapshot.names.get(id));
                windows_json.push(serde_json::json!({
                    "id": idx,
                    "window_key": comp.window_keys.get(&wl_surface.id()).map(uuid::Uuid::to_string),
                    "title": title,
                    "app_id": app_id,
                    "display_name": resolve_display_name(&app_id),
                    "focused": is_focused,
                    "minimized": comp.minimized_windows.contains_key(&wl_surface.id()),
                    "managed_app_id": managed_app_id,
                    "managed_app_name": name.map(|n| &n.name),
                    "name_revision": name.map(|n| n.name_revision),
                    "can_rename": name.is_some_and(|n| n.can_rename),
                }));
            }
            // The taskbar includes minimized windows, even when the space is empty.
            let window_seen = window_updates
                .as_ref()
                .map(|tx| remote::worker::update_windows(tx, !windows_json.is_empty()));
            shared_state.set_window_pids(window_pids);
            let json = web::shared::taskbar_json(windows_json, &snapshot, window_seen);
            if json != prev_taskbar_json {
                prev_taskbar_json = json.clone();
                let msg = format!("taskbar,{}", json);
                info!("Taskbar broadcast: {cur_window_count} windows");
                shared_state.send_text(msg);
                // Cache for the taskbar window list
                *shared_state.last_taskbar_json.lock().unwrap() = Some(json);
                last_visual_activity_at = Instant::now();
            }
        }

        let resize = shared_state.display.take_request();
        let previous = shared_state.display.snapshot();
        let target = resize.as_ref().map_or(previous.desktop, |r| r.target.size);
        let scale = resize.as_ref().map_or(previous.scale, |r| r.target.scale);
        let size_changed = target != previous.desktop;
        let layout_changed = size_changed || scale != previous.scale;
        let fit = resize
            .as_ref()
            .map_or(previous.fit.is_some(), |r| r.fit.is_some());
        let fit_changed = fit != comp.device_fit;
        let (w, h, fps, bitrate) = shared_state.video_parameters(target.width, target.height);
        let current = pipeline.config();
        let format_changed = (
            target.width,
            target.height,
            w,
            h,
            fps,
            bitrate,
            runtime_settings.keyframe_interval(),
        ) != (
            current.source_width,
            current.source_height,
            current.width,
            current.height,
            current.framerate,
            current.bitrate,
            current.keyframe_interval,
        );
        let plan = shared_state.video_plan(bitrate);
        let kbps = plan.kbps;
        // x264 is live-adjustable. Apply its settings at submission, so
        // this iteration cannot undo a repeat's budget while it encodes.
        let rebuild = format_changed
            || (!pipeline.uses_x264()
                && Instant::now() >= rate_rebuild_at
                && !pipeline.set_bitrate(kbps));
        let mut display_changed = false;
        if resize.is_some() || (rebuild && Instant::now() >= video_update_retry_at) {
            video_update_retry_at = Instant::now() + Duration::from_secs(3);
            let result = (|| -> Result<(), String> {
                let prepared = if size_changed {
                    Some(backend.prepare_resize(target.width, target.height)?)
                } else {
                    None
                };
                let replacement = if rebuild {
                    let new_pipeline = gstreamer::VideoPipeline::with_bitrate(
                        PipelineConfig {
                            source_width: target.width,
                            source_height: target.height,
                            width: w,
                            height: h,
                            framerate: fps,
                            bitrate,
                            codec: config.webrtc.video_codec,
                            hardware_encoder: config.webrtc.hardware_encoder,
                            keyframe_interval: runtime_settings.keyframe_interval(),
                            latency_ms: config.webrtc.pipeline_latency_ms,
                        },
                        kbps,
                    )
                    .map_err(|e| e.to_string())?;
                    let _ = pipeline.stop();
                    if let Err(e) = new_pipeline.start() {
                        let _ = new_pipeline.stop();
                        let _ = pipeline.start();
                        return Err(e.to_string());
                    }
                    Some(new_pipeline)
                } else {
                    None
                };
                if let Some(request) = resize.as_ref().filter(|r| r.persist) {
                    if let Err(e) = console_config::update(|c| c.display = Some(request.target)) {
                        if let Some(new_pipeline) = replacement {
                            let _ = new_pipeline.stop();
                            let _ = pipeline.start();
                        }
                        return Err(format!("Cannot save desktop size: {e}"));
                    }
                }
                // No Wayland state is changed until the entire transaction
                // can commit. Scale alone never enters the video format.
                if let Some(new_pipeline) = replacement {
                    pipeline = new_pipeline;
                    if !format_changed {
                        rate_rebuild_at = Instant::now() + Duration::from_secs(3);
                    }
                    rtp.reset();
                }
                if layout_changed || fit_changed {
                    comp.release_pointer_constraint();
                    prev_cursor_pos.reset_remainder();
                    if layout_changed {
                        backend.apply_resize(prepared, scale);
                        comp.refresh_fractional_scale();
                    }
                    comp.update_windows(fit, layout_changed);
                    comp.refresh_pointer(Some(prev_cursor_pos.physical()));
                    comp.cursor_dirty = true;
                    comp.text_input.dirty = true;
                    backend.send_frame_callbacks(&comp);
                    for (window, _) in comp.minimized_windows.values() {
                        backend.send_window_frame(window, &comp);
                    }
                    comp.display_handle.flush_clients().ok();
                    last_render = Instant::now() - Duration::from_secs(1);
                    rtp.force_keyframe = true;
                    let _ = shared_state.input_sender.send(InputEventData {
                        event_type: InputEvent::KeyboardReset,
                        ..Default::default()
                    });
                }
                if resize.is_none() {
                    display_changed |= shared_state.display.set_encoded(display::Size::new(w, h));
                }
                comp.needs_redraw |= rebuild || layout_changed || fit_changed;
                comp.taskbar_dirty |= rebuild || layout_changed;
                video_update_retry_at = Instant::now();
                info!(
                    "Desktop {}x{} at scale {scale}, video {}x{} at {} fps, {} kbps",
                    target.width, target.height, w, h, fps, kbps
                );
                Ok(())
            })();
            if let Err(ref e) = result {
                error!("Display/video update failed: {e}");
            }
            if let Some(request) = resize {
                shared_state
                    .display
                    .complete(request, result, display::Size::new(w, h));
                display_changed = true;
            }
            last_visual_activity_at = Instant::now();
        }
        if display_changed {
            shared_state.send_text(shared_state.display_message());
        }

        *shared_state.video_rate.lock().unwrap() = webrtc::pacing::VideoRate {
            target: pipeline.config().bitrate,
            // Delivery feedback always uses the actual link budget, even
            // when x264 packs multiple frame intervals into one repeat.
            kbps: if pipeline.uses_x264() {
                kbps
            } else {
                pipeline.bitrate()
            },
        };
        if shared_state.take_keyframe_request() | runtime_settings.take_keyframe_request() {
            rtp.force_keyframe = true;
            comp.needs_redraw = true;
        }
        if comp.needs_redraw {
            last_visual_activity_at = Instant::now();
        }

        let next_render_state = desired_render_state(&shared_state, last_visual_activity_at);
        if next_render_state != render_state {
            handle_render_state_transition(
                render_state,
                next_render_state,
                &mut backend,
                &mut comp,
                &mut rtp,
                &mut last_frame,
                &mut last_render,
            );
            render_state = next_render_state;
            shared_state.set_render_state(render_state);
        }

        serve_window_previews(&shared_state, &mut comp, &mut backend);

        let first_frame = observer_wait.as_ref().map(|(since, previous)| {
            let committed = comp
                .window_content_seq
                .iter()
                .any(|(id, seq)| previous.get(id) != Some(seq));
            (since.elapsed(), committed)
        });
        if render_state == RenderState::Active {
            observer_wait = None;
            let frame_duration =
                Duration::from_micros(1_000_000 / u64::from(pipeline.config().framerate.max(1)));
            // Clients prepare the next buffer while we deliver the previous frame.
            backend.send_frame_callbacks(&comp);
            comp.display_handle.flush_clients().ok();

            let deadline = last_frame + frame_duration;
            if let Some(until) = comp
                .page_read_wakeup(Instant::now())
                .filter(|t| *t < deadline)
            {
                rtp.pull_until(&pipeline, &shared_state, until, debug_video);
                continue;
            }
            // During a paste the next read or editor commit may arrive well
            // before the next video frame. Drain ready packets, then wait on
            // Wayland, writer wakeups and the paste deadline instead of appsink.
            if comp.clipboard_paste.busy() {
                while let Some(until) = comp.next_input_wakeup(Instant::now()) {
                    let until = deadline.min(until);
                    if Instant::now() >= until {
                        break;
                    }
                    rtp.pull_until(&pipeline, &shared_state, Instant::now(), debug_video);
                    let wait = until.saturating_duration_since(Instant::now());
                    event_loop.dispatch(Some(wait), &mut comp)?;
                    comp.display_handle.flush_clients().ok();
                }
                if Instant::now() < deadline {
                    // Service deferred input immediately, keeping the frame deadline.
                    continue;
                }
            }
            rtp.pull_until(&pipeline, &shared_state, deadline, debug_video);
            last_frame = Instant::now();

            // Pick up commits that arrived during the wait.
            event_loop.dispatch(Some(Duration::ZERO), &mut comp)?;
            comp.clipboard_paste.poll(Instant::now());
            comp.display_handle.flush_clients().ok();

            let plan = shared_state.video_plan(bitrate);
            if plan.recover
                && last_recovery.is_none_or(|last: Instant| {
                    last.elapsed() >= webrtc::media_track::RECOVERY_INTERVAL
                })
            {
                rtp.force_keyframe = true;
                comp.needs_redraw = true;
                last_recovery = Some(Instant::now());
            }

            // The one-second refresh still renders for observers. Repeats
            // never count as redraws, visual activity or observer frames.
            let render = comp.needs_redraw
                || rtp.force_keyframe
                || last_render.elapsed() >= Duration::from_secs(1);
            if render && (plan.blocked || pipeline.frame_queued()) {
                if debug_video {
                    shared_state.record_video_skip();
                }
            } else if render {
                comp.needs_redraw = false;
                match backend.render_frame(&mut comp) {
                    Some(pixels) => {
                        render_frames += 1;
                        last_render = Instant::now();
                        let frame_at = last_render;
                        let pixel_len = pixels.len() as u64;
                        if observer_active {
                            push_observer_frame(
                                &shared_state,
                                &comp,
                                pixels.clone(),
                                pipeline.config().source_width,
                                pipeline.config().source_height,
                                comp.output_scale(),
                                frame_at,
                            );
                        }
                        if let Err(e) = rtp.submit(&mut pipeline, &plan, pixels, frame_at) {
                            comp.needs_redraw = true;
                            warn!("Failed to push frame: {}", e);
                            continue;
                        }
                        frame_count += 1;
                        byte_count += pixel_len;
                    }
                    None => {
                        warn!(
                            "render_frame returned None (windows={})",
                            comp.space.elements().count()
                        );
                    }
                }
            } else if plan.can_refine
                && !had_input
                && input_rx.is_empty()
                && comp.deferred_input.is_empty()
            {
                if let Some(size) = rtp.repeat(&mut pipeline, plan.still_kbps, Instant::now()) {
                    frame_count += 1;
                    byte_count += size;
                }
            }
        } else if observer_active && observer_frame_due(last_observer_frame.elapsed(), first_frame)
        {
            observer_wait = None;
            // Refresh once a second as with viewers, so a still desktop also
            // reaches an observer that just restarted, with its current focus.
            if first_frame.is_some()
                || comp.needs_redraw
                || last_render.elapsed() >= Duration::from_secs(1)
            {
                comp.needs_redraw = false;
                match backend.render_frame(&mut comp) {
                    Some(pixels) => {
                        render_frames += 1;
                        last_render = Instant::now();
                        push_observer_frame(
                            &shared_state,
                            &comp,
                            pixels,
                            pipeline.config().source_width,
                            pipeline.config().source_height,
                            comp.output_scale(),
                            last_render,
                        );
                    }
                    None => {
                        warn!(
                            "render_frame returned None (windows={})",
                            comp.space.elements().count()
                        );
                    }
                }
            }
            backend.send_frame_callbacks(&comp);
            comp.display_handle.flush_clients().ok();
            last_observer_frame = Instant::now();
        }

        if last_stats.elapsed() >= Duration::from_secs(1) {
            let secs = last_stats.elapsed().as_secs_f64();
            let windows = comp.space.elements().count();
            // Application workers log to a per-application file; keep it to events.
            log::log!(
                if remote::worker::is_worker() { log::Level::Debug } else { log::Level::Info },
                "Loop stats: idle={}, viewers={}, rtp_receivers={}, windows={}, rendered={}, pushed={}, rtp_pkts={}, secs={:.1}",
                render_state.as_str(),
                shared_state.webrtc_sessions(),
                shared_state.rtp_receiver_count(),
                windows,
                render_frames,
                frame_count,
                rtp.packets,
                secs
            );
            if debug_video {
                log::debug!(
                    "Video encoder push_to_broadcast_max_ms={:.1}",
                    std::mem::take(&mut rtp.max_delay).as_secs_f64() * 1000.0
                );
            }
            {
                let mut stats = shared_state.stats.lock().unwrap();
                stats.fps = frame_count as f64 / secs;
                stats.bandwidth = (byte_count as f64 * 8.0 / secs) as u64;
                stats.total_frames += frame_count;
                stats.total_bytes += byte_count;
                if let Some((sample_at, ticks)) =
                    read_process_cpu_ticks().map(|ticks| (Instant::now(), ticks))
                {
                    if let Some((prev_at, prev_ticks)) = last_process_cpu_sample {
                        let elapsed = sample_at.duration_since(prev_at).as_secs_f64();
                        if elapsed > 0.0 && ticks >= prev_ticks {
                            let hz = clock_ticks_per_second();
                            stats.cpu_percent =
                                ((ticks - prev_ticks) as f64 / hz / elapsed) * 100.0;
                        }
                    }
                    last_process_cpu_sample = Some((sample_at, ticks));
                }
                if let Some(mem_used) = read_process_rss_bytes() {
                    stats.mem_used = mem_used;
                }
            }
            shared_state.send_text(format!("stats,{}", shared_state.stats_json()));
            // Re-broadcast cursor state so newly connected sessions get it
            shared_state.send_text(prev_cursor_message.clone());
            render_frames = 0;
            frame_count = 0;
            byte_count = 0;
            rtp.packets = 0;
            last_stats = Instant::now();
        }
    }

    info!("Shutting down...");
    shared_state.request_shutdown();
    shared_state.terminals.shutdown();
    uplink::shutdown();
    tokio_rt.block_on(async {
        let stop_apps = async {
            if let Some(apps) = shared_state.apps_state() {
                if let Err(err) = apps.shutdown_running_apps_with_state().await {
                    warn!("Failed to save running apps during shutdown: {err}");
                }
            }
        };
        tokio::join!(shared_state.proxy_panel.shutdown(), stop_apps);
    });
    let _ = pipeline.stop();
    tokio_rt.shutdown_timeout(Duration::from_secs(3));
    cleanup_env_file();
    cleanup_wayland_socket(&socket_name);
    info!("ivnc stopped");
    Ok(())
}

fn drain_input_events(
    input_rx: &mut mpsc::UnboundedReceiver<InputEventData>,
    injector: &mut MainAgentInjector<'_>,
    shared: &Arc<web::SharedState>,
    prev_button_mask: &mut u32,
    key_repeats: &mut KeyRepeats,
    agent_seat: &mut AgentSeat,
) -> bool {
    use smithay::utils::SERIAL_COUNTER;

    let mut had_input = false;
    loop {
        let next = {
            let paste_blocked = {
                let state = &*injector.state;
                state.ime_paste_pending && state.clipboard_paste.busy()
            };
            if paste_blocked {
                agent_seat.preempt_if_epoch_changed(injector, Instant::now());
                let still_blocked = {
                    let state = &*injector.state;
                    state.ime_paste_pending && state.clipboard_paste.busy()
                };
                if still_blocked {
                    return had_input;
                }
            }
            let state = &mut *injector.state;
            state.ime_paste_pending = false;
            state
                .clipboard_paste
                .next_input(&mut state.deferred_input, input_rx, Instant::now())
        };
        let Some(mut ev) = next else {
            break;
        };
        let now = Instant::now();
        match agent_seat.before_human_event(injector, &ev, now) {
            HumanEventDecision::Inject => {}
            HumanEventDecision::Swallow | HumanEventDecision::Suppress => continue,
        }
        // Events can have queued while an administrator changed the desktop.
        if ev
            .geometry_revision
            .is_some_and(|r| r != shared.display.snapshot().revision)
        {
            continue;
        }
        had_input = true;
        let state = &mut *injector.state;
        let serial = SERIAL_COUNTER.next_serial();
        // Use monotonic clock for Wayland event timestamps (milliseconds).
        // The frontend doesn't send timestamps for keyboard events, so
        // ev.timestamp is 0 — Chromium may discard events with time=0.
        let time = (state.start_time.elapsed().as_millis() & 0xFFFFFFFF) as u32;

        match ev.event_type {
            InputEvent::MouseMove => {
                let (x, y) = inject_pointer_motion(
                    state,
                    &ev,
                    shared.display_size(),
                    injector.prev_cursor_pos,
                    serial,
                    time,
                );

                // Synthesize button events from buttonMask changes.
                // The frontend sends m,x,y,buttonMask,0 — button state is
                // encoded in the mask, not as separate b,button,pressed messages.
                let new_mask = ev.button_mask;
                if new_mask != *prev_button_mask {
                    info!(
                        "ButtonMask changed: {} -> {} at ({},{})",
                        *prev_button_mask, new_mask, ev.mouse_x, ev.mouse_y
                    );
                    let changed = new_mask ^ *prev_button_mask;
                    for bit in 0..5u8 {
                        if changed & (1 << bit) != 0 {
                            let pressed = new_mask & (1 << bit) != 0;
                            let synth = InputEventData {
                                event_type: InputEvent::MouseButton,
                                mouse_x: x as i32,
                                mouse_y: y as i32,
                                mouse_button: bit,
                                button_pressed: pressed,
                                ..Default::default()
                            };
                            let btn_serial = SERIAL_COUNTER.next_serial();
                            inject_button(state, &synth, btn_serial, time);
                        }
                    }
                    *prev_button_mask = new_mask;
                }
            }
            InputEvent::MouseButton => {
                inject_button(state, &ev, serial, time);
            }
            InputEvent::MouseWheel => {
                inject_scroll(state, &ev, time);
            }
            InputEvent::Keyboard => {
                inject_key(state, &ev, serial, time, Some(key_repeats));
            }
            InputEvent::KeyboardRepeat { .. } => {
                let keyboard = state.seat.get_keyboard().unwrap();
                if let Some(code) = key_repeats.browser(&ev, keyboard.last_enter(), now) {
                    repeat_key(state, code, serial, time);
                }
            }
            InputEvent::KeyboardReset => {
                *key_repeats = KeyRepeats::default();
                state.release_pointer_constraint();
                // Release every pressed key and pointer button to clear stuck state,
                // except the keys an agent holds and releases by itself.
                let keyboard = state.seat.get_keyboard().unwrap();
                let pressed = keyboard.pressed_keys();
                for kc in pressed {
                    if agent_seat.agent_holds_key(kc.raw()) {
                        continue;
                    }
                    let s = smithay::utils::SERIAL_COUNTER.next_serial();
                    keyboard.input::<(), _>(
                        state,
                        kc,
                        smithay::backend::input::KeyState::Released,
                        s,
                        time,
                        |_, _, _| smithay::input::keyboard::FilterResult::Forward,
                    );
                }
                for bit in 0..5u8 {
                    if *prev_button_mask & (1 << bit) != 0 {
                        inject_button(
                            state,
                            &InputEventData {
                                event_type: InputEvent::MouseButton,
                                mouse_button: bit,
                                button_pressed: false,
                                ..Default::default()
                            },
                            SERIAL_COUNTER.next_serial(),
                            time,
                        );
                    }
                }
                *prev_button_mask = 0;
            }
            InputEvent::Ping => {
                shared.send_text("pong".to_string());
            }
            InputEvent::Clipboard | InputEvent::ClipboardBinary => {
                if shared.config.input.enable_clipboard {
                    let binary = ev.event_type == InputEvent::ClipboardBinary;
                    if binary && !shared.runtime_settings.binary_clipboard_enabled() {
                        continue;
                    }
                    if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(&ev.text) {
                        if bytes.len() > clipboard::MAX_CLIPBOARD_BYTES {
                            continue;
                        }
                        if binary {
                            let valid = match ev.mime_type.as_str() {
                                "image/png" => bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
                                "text/html" => std::str::from_utf8(&bytes).is_ok(),
                                _ => false,
                            };
                            if valid {
                                let formats = [clipboard::paste::FormatSpec {
                                    mime: std::mem::take(&mut ev.mime_type),
                                    size: bytes.len(),
                                }];
                                state.install_clipboard_formats(Arc::from(bytes), &formats);
                            }
                        } else if std::str::from_utf8(&bytes).is_ok() {
                            let revision = state.install_clipboard_formats(Arc::from(bytes), &[]);
                            shared.set_clipboard(std::mem::take(&mut ev.text), revision, "browser");
                        }
                    }
                }
            }
            InputEvent::PasteStart => {
                if let Some(command) = ev.paste.as_ref() {
                    state.reserve_paste(command);
                }
            }
            InputEvent::Paste => {
                if let Some(command) = ev.paste.as_ref() {
                    if !command.formats.is_empty()
                        && !shared.runtime_settings.binary_clipboard_enabled()
                    {
                        command.respond("disabled", None);
                        continue;
                    }
                    match state.paste(command) {
                        Ok(revision) => {
                            if let Some(text) = command.plain_text() {
                                shared.set_clipboard(
                                    base64::engine::general_purpose::STANDARD.encode(text),
                                    revision,
                                    "browser",
                                );
                            }
                        }
                        Err(reason) => command.respond(reason, None),
                    }
                }
            }
            InputEvent::TextInput => {
                if !ev.text.is_empty() {
                    if let Some(surface) =
                        state.seat.get_keyboard().and_then(|kb| kb.current_focus())
                    {
                        state.last_user_serial = Some((serial, Instant::now(), surface));
                    }
                    state.inject_committed_text(&ev.text, ev.paste.take(), ev.text_commit.as_ref());
                }
            }
            InputEvent::WindowFocus => {
                if let Some(surface) = state.window_registry.get(ev.window_id as usize).cloned() {
                    state.activate_window(&surface);
                }
            }
            InputEvent::WindowFocusStable => {
                if let Some(key) = ev.window_key {
                    if let Some(surface) = state
                        .window_registry
                        .iter()
                        .find(|surface| state.window_keys.get(&surface.id()) == Some(&key))
                        .cloned()
                    {
                        state.activate_window(&surface);
                    }
                }
            }
            InputEvent::WindowClose => {
                if let Some(surface) = state.window_registry.get(ev.window_id as usize) {
                    if let Some(window) = state.window_for_surface(surface) {
                        // Focus moves only when the client actually destroys the
                        // window: Electron may cancel close to ask about changes.
                        window.toplevel().unwrap().send_close();
                    }
                }
            }
        }
        agent_seat.after_human_event(&ev);
    }
    let state = &mut *injector.state;
    if !state.deferred_input.is_empty() {
        return had_input;
    }
    let keyboard = state.seat.get_keyboard().unwrap();
    if let Some(code) = key_repeats.legacy(keyboard.last_enter(), Instant::now()) {
        let time = state.start_time.elapsed().as_millis() as u32;
        repeat_key(state, code, SERIAL_COUNTER.next_serial(), time);
        had_input = true;
    }
    had_input
}

fn inject_pointer_motion(
    state: &mut Compositor,
    ev: &InputEventData,
    desktop: (u32, u32),
    prev_cursor_pos: &mut PointerPosition,
    serial: smithay::utils::Serial,
    time: u32,
) -> (f64, f64) {
    let ptr = state.seat.get_pointer().unwrap();
    let scale = state.output_scale();
    let (next, delta) = prev_cursor_pos.motion(
        (ev.mouse_x, ev.mouse_y),
        ev.text == "relative",
        desktop,
        scale,
        // Smithay delivers relative motion to the previous focus.
        state.pointer_output(ptr.current_location()),
        state.pointer_scale(),
    );
    let (pos, constrained) = state.pointer_scene(next);
    if constrained {
        prev_cursor_pos.constrained(state.pointer_output(pos), scale);
    }
    let under = state.surface_under(pos);
    ptr.relative_motion(
        state,
        under.clone(),
        &smithay::input::pointer::RelativeMotionEvent {
            delta,
            delta_unaccel: delta,
            utime: state.start_time.elapsed().as_micros() as u64,
        },
    );
    // The lock protocol forbids wl_pointer.motion while locked.
    // Sending unchanged absolute coordinates resets Chromium's
    // relative motion accumulator and discards the raw deltas.
    if !state.pointer_locked() {
        ptr.motion(
            state,
            under.clone(),
            &smithay::input::pointer::MotionEvent {
                location: pos,
                serial,
                time,
            },
        );
    }
    ptr.frame(state);
    state.activate_pointer_constraint();

    // Re-send keyboard focus after the first pointer enter.
    // Chromium's Ozone/Wayland layer ignores keyboard events received
    // before wl_pointer.enter, so we re-send wl_keyboard.enter once
    // the pointer has entered the surface.
    if state.kbd_focus_needs_reenter && under.is_some() {
        let keyboard = state.seat.get_keyboard().unwrap();
        if let Some(focus) = keyboard.current_focus() {
            let reenter_serial = smithay::utils::SERIAL_COUNTER.next_serial();
            info!("Re-sending keyboard focus after first pointer enter");
            keyboard.set_focus(state, None, reenter_serial);
            let reenter_serial2 = smithay::utils::SERIAL_COUNTER.next_serial();
            keyboard.set_focus(state, Some(focus), reenter_serial2);
        }
        state.kbd_focus_needs_reenter = false;
    }
    prev_cursor_pos.physical()
}

struct MainAgentInjector<'a> {
    state: &'a mut Compositor,
    backend: &'a mut HeadlessBackend,
    shared: &'a Arc<web::SharedState>,
    source_width: u32,
    source_height: u32,
    prev_cursor_pos: &'a mut PointerPosition,
}

impl MainAgentInjector<'_> {
    fn time_ms(&self, now: Instant) -> u32 {
        (now.saturating_duration_since(self.state.start_time)
            .as_millis()
            & 0xFFFFFFFF) as u32
    }
}

impl AgentInjector for MainAgentInjector<'_> {
    fn desktop_size(&self) -> (u32, u32) {
        (self.source_width, self.source_height)
    }

    fn motion(&mut self, x: f64, y: f64, now: Instant) {
        let ev = InputEventData {
            event_type: InputEvent::MouseMove,
            mouse_x: x.round() as i32,
            mouse_y: y.round() as i32,
            ..Default::default()
        };
        inject_pointer_motion(
            self.state,
            &ev,
            self.shared.display_size(),
            self.prev_cursor_pos,
            smithay::utils::SERIAL_COUNTER.next_serial(),
            self.time_ms(now),
        );
    }

    fn button(&mut self, button: u8, pressed: bool, now: Instant) {
        let ev = InputEventData {
            event_type: InputEvent::MouseButton,
            mouse_button: button,
            button_pressed: pressed,
            ..Default::default()
        };
        inject_button(
            self.state,
            &ev,
            smithay::utils::SERIAL_COUNTER.next_serial(),
            self.time_ms(now),
        );
    }

    fn scroll(&mut self, dx: f64, dy: f64, now: Instant) {
        let Some(scroll) =
            crate::input::scroll::ScrollDelta::from_agent_pixels(dx, dy, self.state.output_scale())
        else {
            return;
        };
        let frame = scroll.agent_axis_frame(self.time_ms(now));
        let ptr = self.state.seat.get_pointer().unwrap();
        ptr.axis(self.state, frame);
        ptr.frame(self.state);
    }

    fn key(&mut self, keysym: u32, pressed: bool, now: Instant) {
        let ev = InputEventData {
            event_type: InputEvent::Keyboard,
            keysym,
            key_pressed: pressed,
            ..Default::default()
        };
        inject_key(
            self.state,
            &ev,
            smithay::utils::SERIAL_COUNTER.next_serial(),
            self.time_ms(now),
            None,
        );
    }

    fn commit_text(&mut self, text: &str) -> bool {
        self.state.commit_text(text)
    }

    fn read_page(
        &mut self,
        part: u32,
        find: Option<TextFocus>,
        now: Instant,
    ) -> std::task::Poll<Option<agent::page::PageText>> {
        self.state.poll_read_page(part, find, now)
    }

    fn cancel_read_page(&mut self) {
        self.state.cancel_read_page();
    }

    fn begin_paste(
        &mut self,
        text: Arc<[u8]>,
        shortcut: clipboard::paste::Shortcut,
        now: Instant,
    ) -> Result<AgentPasteHandle, &'static str> {
        let (reply, completion) = mpsc::unbounded_channel();
        let valid = Arc::new(AtomicBool::new(true));
        let paste_age = clipboard::paste::TRANSFER_TIMEOUT - AGENT_PASTE_TIMEOUT;
        let command = clipboard::paste::PasteCommand {
            id: 0,
            text,
            formats: Vec::new(),
            shortcut,
            target: None,
            focus: Arc::new(std::sync::Mutex::new(None)),
            valid: valid.clone(),
            started: now.checked_sub(paste_age).unwrap_or(now),
            reply,
            text_commit: None,
        };
        self.state.reserve_paste(&command);
        if let Err(reason) = self.state.paste(&command) {
            valid.store(false, Ordering::Release);
            command.respond(reason, None);
            return Err(reason);
        }
        self.state.ime_paste_pending = true;
        Ok(AgentPasteHandle { valid, completion })
    }

    fn caps_lock(&self) -> bool {
        self.state
            .seat
            .get_keyboard()
            .is_some_and(|keyboard| keyboard.modifier_state().caps_lock)
    }

    fn scene(&self) -> SceneState {
        self.state.observer_scene()
    }

    fn focused_app_id(&self) -> Option<String> {
        let focused = self.state.seat.get_keyboard()?.current_focus()?;
        let surface = self.state.toplevel_surface(&focused);
        smithay::wayland::compositor::with_states(&surface, |states| {
            states
                .data_map
                .get::<smithay::wayland::shell::xdg::XdgToplevelSurfaceData>()
                .and_then(|data| data.lock().unwrap().app_id.clone())
        })
    }

    fn same_client(&self, window: uuid::Uuid) -> bool {
        let Some(surface) = self
            .state
            .seat
            .get_keyboard()
            .and_then(|k| k.current_focus())
        else {
            return false;
        };
        self.state
            .window_keys
            .iter()
            .any(|(id, &key)| key == window && id.same_client_as(&surface.id()))
    }

    fn address_bar(&self) -> Option<compositor::text_input::BarSelection> {
        self.state.address_bar()
    }

    fn render_staleness(
        &mut self,
        frame: u64,
        x: u32,
        y: u32,
        allow_line_change: bool,
        now: Instant,
    ) -> Staleness {
        let Some(pixels) = self.backend.render_frame(self.state) else {
            return Staleness::Unknown;
        };
        let staleness = self.shared.observer.changed_near(
            frame,
            x,
            y,
            &pixels,
            (self.source_width, self.source_height),
            allow_line_change,
        );
        push_observer_frame(
            self.shared,
            self.state,
            pixels,
            self.source_width,
            self.source_height,
            self.state.output_scale(),
            now,
        );
        staleness
    }

    fn start_sharp(&mut self, request: compositor::sharp::SharpRequest, now: Instant) {
        self.state.start_sharp(request, now);
    }

    fn sharp_active(&self) -> bool {
        self.state.sharp_active()
    }

    fn cancel_sharp(&mut self) {
        self.state.cancel_sharp();
    }
}

#[test]
fn agent_commit_has_one_tap_after_done_without_human_activity() {
    let config = Config::default();
    let shared = Arc::new(web::SharedState::new(
        config.clone(),
        config::ui::UiConfig::from_env(&config),
        mpsc::unbounded_channel().0,
        Arc::new(runtime_settings::RuntimeSettings::new(&config)),
        None,
        None,
    ));
    compositor::state::text_input_tests::assert_commit_with_tap(|state, text| {
        let mut injector = MainAgentInjector {
            state,
            backend: &mut HeadlessBackend::new(64, 64, 1.0).unwrap(),
            shared: &shared,
            source_width: 64,
            source_height: 64,
            prev_cursor_pos: &mut PointerPosition::new(64, 64),
        };
        assert!(!injector.commit_text("a\0b"));
        assert!(injector.commit_text(text));
    });
    assert_eq!(shared.human_input.epoch(), 0);
}

fn inject_button(
    state: &mut Compositor,
    ev: &InputEventData,
    serial: smithay::utils::Serial,
    time: u32,
) {
    let button = match ev.mouse_button {
        0 => 0x110u32,
        1 => 0x112,
        2 => 0x111,
        b => 0x110 + b as u32,
    };
    let btn_state = if ev.button_pressed {
        smithay::backend::input::ButtonState::Pressed
    } else {
        smithay::backend::input::ButtonState::Released
    };

    // On press, focus the toplevel window under the pointer so it receives keyboard input.
    // We must use the toplevel's wl_surface (not a subsurface from surface_under()),
    // because Chromium routes keyboard events based on which wl_surface has keyboard focus.
    // Using a subsurface would cause Chromium to ignore key events entirely.
    if ev.button_pressed {
        // Input can already be queued when a scaled window closes or changes
        // shape. Rebase the stationary pointer before choosing its target.
        if state.device_fit {
            state.refresh_pointer(None);
        }
        let pos = state.seat.get_pointer().unwrap().current_location();
        if let Some((window, _)) = state.window_under(pos) {
            if let Some(toplevel) = window.toplevel() {
                let wl_surface = toplevel.wl_surface().clone();
                let keyboard = state.seat.get_keyboard().unwrap();
                if let Some(window) = state.window_for_surface(&wl_surface) {
                    state.space.raise_element(&window, true);
                }
                keyboard.set_focus(state, Some(wl_surface.clone()), serial);
                state.last_user_serial = Some((serial, Instant::now(), wl_surface));
            }
        }
    }

    let ptr = state.seat.get_pointer().unwrap();
    ptr.button(
        state,
        &smithay::input::pointer::ButtonEvent {
            button,
            state: btn_state,
            serial,
            time,
        },
    );
    ptr.frame(state);
    if state.device_fit && !ev.button_pressed && !ptr.is_grabbed() {
        state.refresh_pointer(None);
    }
}

fn inject_scroll(state: &mut Compositor, ev: &InputEventData, time: u32) {
    use smithay::backend::input::Axis;
    use smithay::input::pointer::AxisFrame;
    let ptr = state.seat.get_pointer().unwrap();
    let mut frame = ev
        .scroll
        .map_or_else(|| AxisFrame::new(time), |scroll| scroll.axis_frame(time));
    if ev.wheel_delta_y != 0 {
        frame = frame.value(Axis::Vertical, ev.wheel_delta_y as f64);
    }
    if ev.wheel_delta_x != 0 {
        frame = frame.value(Axis::Horizontal, ev.wheel_delta_x as f64);
    }
    ptr.axis(state, frame);
    ptr.frame(state);
}

fn inject_key(
    state: &mut Compositor,
    ev: &InputEventData,
    serial: smithay::utils::Serial,
    time: u32,
    repeats: Option<&mut KeyRepeats>,
) {
    use smithay::input::keyboard::{FilterResult, Keycode};
    let keyboard = state.seat.get_keyboard().unwrap();
    let key_state = if ev.key_pressed {
        smithay::backend::input::KeyState::Pressed
    } else {
        smithay::backend::input::KeyState::Released
    };

    // Frontend sends X11 keysyms; smithay expects xkb keycodes (evdev + 8).
    // Use a lookup table for the most common keysyms.
    let keycode = match keysym_to_keycode(ev.keysym) {
        Some(code) => code,
        None => {
            warn!("Unknown keysym 0x{:x}; dropping key event", ev.keysym);
            return;
        }
    };
    if ev.key_pressed {
        if let Some(surface) = keyboard.current_focus() {
            state.last_user_serial = Some((serial, Instant::now(), surface));
        }
    }
    let has_focus = keyboard.current_focus().is_some();
    if repeats.is_some() {
        info!(
            "inject_key: keysym=0x{:x} keycode={} pressed={} has_focus={}",
            ev.keysym, keycode, ev.key_pressed, has_focus
        );
    }
    keyboard.input::<(), _>(
        state,
        Keycode::from(keycode),
        key_state,
        serial,
        time,
        |_, _, key| {
            if let Some(repeats) = repeats {
                let xkb = key.xkb().lock().unwrap();
                // SAFETY: update only reads the map while the XKB guard is held.
                let map = unsafe { xkb.keymap() };
                repeats.update(
                    ev,
                    key.raw_code(),
                    keyboard.last_enter(),
                    map,
                    Instant::now(),
                );
            }
            FilterResult::Forward
        },
    );
}

fn repeat_key(
    state: &mut Compositor,
    code: smithay::input::keyboard::Keycode,
    serial: smithay::utils::Serial,
    time: u32,
) {
    use smithay::reexports::wayland_server::protocol::wl_keyboard::KeyState;
    let keyboard = state.seat.get_keyboard().unwrap();
    let Some(surface) = keyboard.current_focus() else {
        return;
    };
    let Some(client) = surface.client() else {
        return;
    };
    // A repeat is not a new XKB down. Older GTK clients accept another
    // press, while v10 lets Chromium set KeyboardEvent.repeat explicitly.
    for resource in keyboard.client_keyboards(&client) {
        let key_state = match resource.version() {
            10.. => KeyState::Repeated,
            4.. => KeyState::Pressed,
            _ => continue, // No repeat_info, the client still runs its timer.
        };
        resource.key(serial.into(), time, code.raw() - 8, key_state);
    }
    state.last_user_serial = Some((serial, Instant::now(), surface));
}

#[derive(Default)]
struct RtpOutput {
    force_keyframe: bool,
    schedule: picture::Schedule,
    last_picture: Option<gst::Buffer>,
    frame: Vec<Vec<u8>>,
    timestamp: Option<u32>,
    last_sample: Option<Instant>,
    packets: u64,
    pushed: std::collections::VecDeque<Submission>,
    max_delay: Duration,
}

impl RtpOutput {
    fn submit(
        &mut self,
        pipeline: &mut gstreamer::VideoPipeline,
        plan: &VideoPlan,
        pixels: Vec<u8>,
        at: Instant,
    ) -> Result<(), gstreamer::GstError> {
        let mut picture = Picture::Update;
        let mut keyframe = self.force_keyframe;
        if pipeline.uses_x264() {
            if self
                .last_picture
                .as_ref()
                .and_then(|buffer| buffer.map_readable().ok())
                .is_none_or(|previous| picture::substantial_change(&previous, &pixels))
            {
                picture = Picture::Motion;
            }
            let encoding = self.schedule.render(
                at,
                picture,
                keyframe,
                plan,
                pipeline.config().keyframe_interval,
            );
            pipeline.set_video_rate(encoding.kbps, encoding.wide_vbv);
            keyframe = encoding.keyframe;
        } else {
            pipeline.set_bitrate(plan.kbps);
        }
        if keyframe {
            pipeline.request_keyframe();
        }
        let frame = gst::Buffer::from_slice(pixels);
        if let Err(e) = pipeline.push_picture(&frame) {
            self.force_keyframe |= keyframe;
            return Err(e);
        }
        self.force_keyframe = false;
        if pipeline.uses_x264() {
            self.last_picture = Some(frame);
        }
        self.record_push(Submission {
            at,
            picture,
            kbps: plan.still_kbps,
        });
        Ok(())
    }

    fn repeat(
        &mut self,
        pipeline: &mut gstreamer::VideoPipeline,
        kbps: u32,
        at: Instant,
    ) -> Option<u64> {
        // appsrc can already be empty while x264 is still encoding. Wait
        // for the previous RTP marker as well, without blocking the loop.
        if !self.pushed.is_empty() || !self.schedule.repeat_due(at) || pipeline.frame_queued() {
            return None;
        }
        let frame = self.last_picture.as_ref()?;
        let size = frame.size() as u64;
        if !pipeline.set_repeat_rate(kbps) {
            return None;
        }
        if let Err(e) = pipeline.push_picture(frame) {
            self.schedule = picture::Schedule::default();
            warn!("Failed to repeat frame: {}", e);
            return None;
        }
        self.record_push(Submission {
            at,
            picture: Picture::Repeat,
            kbps,
        });
        Some(size)
    }

    fn reset(&mut self) {
        self.force_keyframe = true;
        self.schedule = picture::Schedule::default();
        self.last_picture = None;
        self.frame.clear();
        self.timestamp = None;
        self.last_sample = None;
        self.pushed.clear();
    }

    fn record_push(&mut self, frame: Submission) {
        // Bound tracking even if an encoder stops producing packets.
        if self.pushed.len() == 128 {
            self.pushed.pop_front();
        }
        self.pushed.push_back(frame);
    }

    fn pull_until(
        &mut self,
        pipeline: &gstreamer::VideoPipeline,
        shared: &web::SharedState,
        deadline: Instant,
        debug: bool,
    ) {
        use webrtc::media_track::rtp_util;
        // Wait on appsink instead of sleeping through a completed frame. Past
        // the deadline, drain only the packets already available.
        while let Some(sample) = pipeline.try_pull_sample_timeout(
            deadline
                .saturating_duration_since(Instant::now())
                .as_millis() as u64,
        ) {
            let Some(buffer) = sample.buffer() else {
                continue;
            };
            let map = buffer.map_readable().unwrap();
            let data = map.as_slice();
            let ts = rtp_util::get_timestamp(data);
            if ts != self.timestamp && !self.frame.is_empty() {
                self.flush(shared, debug);
            }
            self.timestamp = ts;
            self.frame.push(data.to_vec());
            self.last_sample = Some(Instant::now());
            if rtp_util::is_marker_set(data) {
                self.flush(shared, debug);
            }
        }
        // Account for sub-millisecond rounding and an inactive sink.
        if let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
            std::thread::sleep(remaining);
        }
        if !self.frame.is_empty()
            && self
                .last_sample
                .is_some_and(|ts| ts.elapsed() >= Duration::from_millis(50))
        {
            self.flush(shared, debug);
        }
    }

    fn flush(&mut self, shared: &web::SharedState, debug: bool) {
        if let Some(flags) = self.frame.last_mut().and_then(|packet| packet.get_mut(1)) {
            *flags |= 0x80;
        }
        self.packets += self.frame.len() as u64;
        let keyframe =
            webrtc::media_track::is_keyframe(shared.config.webrtc.video_codec, &self.frame);
        if let Some(frame) = self.pushed.pop_front() {
            if debug {
                self.max_delay = self.max_delay.max(frame.at.elapsed());
            }
            if self.last_picture.is_some() {
                self.schedule
                    .output(frame, keyframe, self.frame.iter().map(Vec::len).sum());
            }
        }
        shared.broadcast_rtp(std::mem::take(&mut self.frame).into(), keyframe);
    }
}

fn push_observer_frame(
    shared_state: &web::SharedState,
    comp: &Compositor,
    pixels: Vec<u8>,
    width: u32,
    height: u32,
    scale: f64,
    at: Instant,
) {
    if comp.sharp_active() {
        return;
    }
    let scene = comp.observer_scene();
    shared_state
        .observer
        .push(pixels, width, height, scale, scene, at);
}

/// Answers toolbar hover thumbnails without waking the desktop encoder.
fn serve_window_previews(
    shared_state: &web::SharedState,
    comp: &mut Compositor,
    backend: &mut HeadlessBackend,
) {
    use web::window_preview::WindowPreviewReply;
    while let Some(request) = shared_state.window_previews.take() {
        let surface = comp
            .window_registry
            .iter()
            .find(|surface| comp.window_keys.get(&surface.id()) == Some(&request.key))
            .cloned();
        let Some((surface, window)) =
            surface.and_then(|s| comp.window_for_surface(&s).map(|w| (s, w)))
        else {
            let _ = request.reply.send(WindowPreviewReply::NotFound);
            continue;
        };
        let minimized = comp.minimized_windows.contains_key(&surface.id());
        let seq = comp
            .window_content_seq
            .get(&surface.id())
            .copied()
            .unwrap_or_default();
        // Covered and minimized windows get no regular frame callbacks.
        backend.send_window_frame(&window, comp);
        comp.display_handle.flush_clients().ok();
        let reply = if request.since == Some(seq) {
            WindowPreviewReply::Unchanged { seq, minimized }
        } else {
            match backend.render_window(&window, request.width, request.height) {
                Some((width, height, pixels)) => WindowPreviewReply::Frame {
                    width,
                    height,
                    pixels,
                    seq,
                    minimized,
                },
                None => WindowPreviewReply::Failed,
            }
        };
        let _ = request.reply.send(reply);
    }
}

fn observer_frame_due(since_last: Duration, first_frame: Option<(Duration, bool)>) -> bool {
    match first_frame {
        Some((waiting, committed)) => {
            waiting
                >= if committed {
                    OBSERVER_FIRST_FRAME_DELAY
                } else {
                    OBSERVER_FIRST_FRAME_TIMEOUT
                }
        }
        None => since_last >= OBSERVER_FRAME_INTERVAL,
    }
}

#[test]
fn first_idle_observer_frame_waits_for_a_commit_or_timeout() {
    let overdue = Duration::from_secs(1);
    assert!(!observer_frame_due(
        overdue,
        Some((Duration::from_millis(149), false))
    ));
    assert!(!observer_frame_due(
        overdue,
        Some((Duration::from_millis(99), true))
    ));
    assert!(observer_frame_due(
        Duration::ZERO,
        Some((Duration::from_millis(100), true))
    ));
    assert!(observer_frame_due(
        overdue,
        Some((Duration::from_millis(150), false))
    ));
    assert!(!observer_frame_due(Duration::ZERO, None));
    assert!(observer_frame_due(OBSERVER_FRAME_INTERVAL, None));
}

fn desired_render_state(
    shared: &web::SharedState,
    last_visual_activity_at: Instant,
) -> RenderState {
    let has_transport_viewers = shared.webrtc_sessions() > 0 || shared.rtp_receiver_count() > 0;
    if !has_transport_viewers {
        return RenderState::NoViewerIdle;
    }

    let viewers = shared.client_viewer_summary();
    if viewers.has_recent_client_wakeup {
        return RenderState::Active;
    }
    if viewers.has_connections && viewers.all_clients_inactive {
        return RenderState::NoViewerIdle;
    }

    if last_visual_activity_at.elapsed() >= VIEWER_QUIET_IDLE_AFTER {
        return RenderState::ViewerQuietIdle;
    }

    RenderState::Active
}

#[allow(clippy::too_many_arguments)]
fn handle_render_state_transition(
    previous: RenderState,
    next: RenderState,
    backend: &mut HeadlessBackend,
    comp: &mut Compositor,
    rtp: &mut RtpOutput,
    last_frame: &mut Instant,
    last_render: &mut Instant,
) {
    if next != RenderState::Active {
        rtp.last_picture = None;
    }
    match (previous, next) {
        (RenderState::Active, RenderState::ViewerQuietIdle) => {
            info!("Entering viewer quiet idle: no window activity");
        }
        (RenderState::Active, RenderState::NoViewerIdle) => {
            info!("Entering deep idle: no active viewers");
        }
        (_, RenderState::Active) => {
            info!("Leaving render idle: active viewer or window activity detected");
            backend.reset_damage();
            comp.needs_redraw = true;
            comp.taskbar_dirty = true;
            rtp.reset();
            *last_frame = Instant::now();
            *last_render = Instant::now() - Duration::from_secs(1);
        }
        (RenderState::ViewerQuietIdle, RenderState::NoViewerIdle) => {
            info!("Entering deep idle: all viewers inactive");
        }
        (RenderState::NoViewerIdle, RenderState::ViewerQuietIdle) => {
            info!("Leaving deep idle: viewer available, waiting for window activity");
            backend.reset_damage();
            comp.needs_redraw = true;
            comp.taskbar_dirty = true;
            rtp.reset();
            *last_frame = Instant::now();
            *last_render = Instant::now() - Duration::from_secs(1);
        }
        _ => {}
    }
}

fn read_process_cpu_ticks() -> Option<u64> {
    let stat = std::fs::read_to_string("/proc/self/stat").ok()?;
    let after_comm = stat.rsplit_once(") ")?.1;
    let fields: Vec<&str> = after_comm.split_whitespace().collect();
    let utime = fields.get(11)?.parse::<u64>().ok()?;
    let stime = fields.get(12)?.parse::<u64>().ok()?;
    Some(utime + stime)
}

fn read_process_rss_bytes() -> Option<u64> {
    let statm = std::fs::read_to_string("/proc/self/statm").ok()?;
    let rss_pages = statm.split_whitespace().nth(1)?.parse::<u64>().ok()?;
    Some(rss_pages * page_size_bytes())
}

fn clock_ticks_per_second() -> f64 {
    static HZ: std::sync::OnceLock<f64> = std::sync::OnceLock::new();
    *HZ.get_or_init(|| unsafe {
        let value = libc::sysconf(libc::_SC_CLK_TCK);
        if value > 0 {
            value as f64
        } else {
            100.0
        }
    })
}

fn page_size_bytes() -> u64 {
    static PAGE_SIZE: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *PAGE_SIZE.get_or_init(|| unsafe {
        let value = libc::sysconf(libc::_SC_PAGESIZE);
        if value > 0 {
            value as u64
        } else {
            4096
        }
    })
}

async fn run_async_services(
    config: Config,
    shared: Arc<web::SharedState>,
    runtime_settings: Arc<runtime_settings::RuntimeSettings>,
    listener: Option<std::net::TcpListener>,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let upload_settings = file_upload::FileUploadSettings::from_config(&config);

    // Session manager (WebRTC)
    let session_manager = if config.webrtc.enabled {
        // Resolve a routable IP for the ICE-TCP candidate.
        // 0.0.0.0 is not valid in SDP — the browser needs an actual address.
        let bind_ip: std::net::IpAddr = config
            .http
            .host
            .parse()
            .unwrap_or(std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED));
        let candidate_ip = if bind_ip.is_unspecified() {
            std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)
        } else {
            bind_ip
        };
        let listen_addr = std::net::SocketAddr::new(candidate_ip, config.http.port);
        info!("ICE-TCP candidate address: {}", listen_addr);
        let sm = SessionManager::new(
            config.webrtc.clone(),
            shared.input_sender.clone(),
            upload_settings,
            runtime_settings.clone(),
            shared.clone(),
            16,
            listen_addr,
        );
        Some(Arc::new(sm))
    } else {
        None
    };

    // Apps manager
    let apps_state = if remote::worker::is_worker() {
        None
    } else {
        match crate::apps::api::AppsState::new(shared.proxy_panel.clone()) {
            Ok(ps) => {
                info!("Apps manager initialized");
                let ps_arc = std::sync::Arc::new(ps);
                ps_arc.start_monitor();

                // Restore the last running set before applying autostart rules.
                let ps_clone = ps_arc.clone();
                tokio::spawn(async move {
                    if let Err(error) = ps_clone.start_builtin_apps().await {
                        log::warn!("Miao autostart failed: {}", error);
                    }
                    // Wait a bit for the system to stabilize
                    tokio::time::sleep(tokio::time::Duration::from_secs(2)).await;
                    ps_clone.initialize_running_apps().await;
                });

                Some(ps_arc)
            }
            Err(e) => {
                warn!("Failed to init Apps manager: {}", e);
                None
            }
        }
    };

    // HTTP server
    let port = config.http.port;
    info!("Starting HTTP server on port {}", port);
    if let Some(ps) = &apps_state {
        shared.set_apps_state(ps.clone());
    }
    web::run_http_server_with_webrtc(
        listener,
        shared.clone(),
        session_manager,
        config.http.tls,
        apps_state,
    )
    .await
    .map_err(|e| -> Box<dyn std::error::Error + Send + Sync> {
        format!("HTTP server error: {}", e).into()
    })?;

    Ok(())
}

#[test]
fn cli_dimensions_only_override_explicit_axes() {
    let mut config: Config =
        toml::from_str("[display]\nwidth=1280\nheight=800\nscale=1.5").unwrap();
    apply_cli_overrides(&mut config, &RunArgs::parse_from(["ivnc"]));
    assert_eq!(
        (
            config.display.width,
            config.display.height,
            config.display.scale
        ),
        (1280, 800, 1.5)
    );
    apply_cli_overrides(
        &mut config,
        &RunArgs::parse_from(["ivnc", "--width", "1600"]),
    );
    assert_eq!(
        (
            config.display.width,
            config.display.height,
            config.display.scale
        ),
        (1600, 800, 1.5)
    );
}

fn apply_cli_overrides(config: &mut Config, args: &RunArgs) {
    config.display.width = args.width.unwrap_or(config.display.width);
    config.display.height = args.height.unwrap_or(config.display.height);

    if let Some(port) = args.http_port {
        config.http.port = port;
    }
    if let Some(v) = args.basic_auth_enabled {
        config.http.basic_auth_enabled = v;
    }
    if let Some(ref p) = args.basic_auth_password {
        config.http.basic_auth_password = p.clone();
    }
    if let Some(v) = args.binary_clipboard_enabled {
        config.input.enable_binary_clipboard = v;
    }
    if let Some(v) = args.commands_enabled {
        config.input.enable_commands = v;
    }
    if let Some(v) = args.terminal_enabled {
        config.ui_features.terminal_enabled = v;
        config.terminal.enabled = v;
    } else {
        config.terminal.enabled = config.terminal.enabled && config.ui_features.terminal_enabled;
    }
    if let Some(v) = args.proxy_enabled {
        config.ui_features.proxy_enabled = v;
    }
    if let Some(v) = args.console_enabled {
        config.ui_features.console_enabled = v;
    }
    if let Some(ref ft) = args.file_transfers {
        config.input.file_transfers = ft.split(',').map(|s| s.trim().to_string()).collect();
    }
    if let Some(ref d) = args.upload_dir {
        config.input.upload_dir = d.clone();
    }
    if let Some(ref c) = args.webrtc_public_candidate {
        config.webrtc.public_candidate = Some(c.clone());
    }
    if let Some(v) = args.webrtc_candidate_from_host_header {
        config.webrtc.candidate_from_host_header = v;
    }
    if args.tls {
        config.http.tls = true;
    }
}

/// Set up GTK CSS to hide headerbars on fullscreen windows.
/// Dialogs are excluded so their controls stay visible.
fn setup_gtk_css_env() {
    // Only hide headerbar on fullscreen windows, exclude dialogs
    let css = "\
window.fullscreen:not(.dialog):not(.messagedialog) headerbar {\n\
  min-height: 0;\n\
  padding: 0;\n\
  margin: 0 0 -100px 0;\n\
  border: none;\n\
  background: none;\n\
  box-shadow: none;\n\
  opacity: 0;\n\
}\n\
window.fullscreen:not(.dialog):not(.messagedialog) headerbar * {\n\
  min-height: 0;\n\
  min-width: 0;\n\
  padding: 0;\n\
  margin: 0;\n\
}\n\
window.fullscreen:not(.dialog):not(.messagedialog) .titlebar {\n\
  min-height: 0;\n\
  padding: 0;\n\
  margin: 0 0 -100px 0;\n\
  border: none;\n\
  background: none;\n\
  box-shadow: none;\n\
  opacity: 0;\n\
}\n\
window.fullscreen:not(.dialog):not(.messagedialog) .titlebar * {\n\
  min-height: 0;\n\
  min-width: 0;\n\
  padding: 0;\n\
  margin: 0;\n\
}\n\
/* Ensure dialog action areas stay visible */\n\
.dialog actionbar,\n\
.messagedialog actionbar {\n\
  min-height: 40px;\n\
}\n";

    // Write CSS to ivnc-specific directory
    let runtime_dir = env::var("XDG_RUNTIME_DIR")
        .unwrap_or_else(|_| format!("/run/user/{}", unsafe { libc::getuid() }));
    let ivnc_dir = format!("{}/ivnc", runtime_dir);
    if std::fs::create_dir_all(&ivnc_dir).is_err() {
        warn!("Failed to create ivnc runtime dir {}", ivnc_dir);
        return;
    }

    let css_path = format!("{}/gtk-headerbar.css", ivnc_dir);
    if std::fs::write(&css_path, css).is_err() {
        warn!("Failed to write GTK CSS to {}", css_path);
        return;
    }
    info!("Wrote GTK CSS to {}", css_path);

    // GTK_CSS tells GTK to load this CSS file in addition to the theme's CSS.
    env::set_var("GTK_CSS", &css_path);
    info!("Set GTK_CSS={}", css_path);
}

/// Returns the path to the iVnc env file: `$XDG_RUNTIME_DIR/ivnc/env`
fn env_file_path() -> String {
    let runtime_dir = env::var("XDG_RUNTIME_DIR")
        .unwrap_or_else(|_| format!("/run/user/{}", unsafe { libc::getuid() }));
    format!("{}/ivnc/env", runtime_dir)
}

/// Handle `ivnc env` subcommand: print export statements for the running instance.
fn handle_env_command() {
    let path = env_file_path();
    match std::fs::read_to_string(&path) {
        Ok(content) => {
            for line in content.lines() {
                if !line.is_empty() {
                    println!("export {}", line);
                }
            }
        }
        Err(_) => {
            eprintln!("iVnc is not running (env file not found: {})", path);
            std::process::exit(1);
        }
    }
}

/// Write environment variables to `$XDG_RUNTIME_DIR/ivnc/env` for external process discovery.
fn write_env_file() {
    let path = env_file_path();
    let wayland_display = env::var("WAYLAND_DISPLAY").unwrap_or_default();
    let runtime_dir = env::var("XDG_RUNTIME_DIR")
        .unwrap_or_else(|_| format!("/run/user/{}", unsafe { libc::getuid() }));
    let content = format!(
        "WAYLAND_DISPLAY={}\nXDG_RUNTIME_DIR={}\nXDG_SESSION_TYPE=wayland\nGDK_BACKEND=wayland\n",
        wayland_display, runtime_dir
    );
    match std::fs::write(&path, &content) {
        Ok(_) => info!("Wrote env file to {}", path),
        Err(e) => warn!("Failed to write env file {}: {}", path, e),
    }
}

/// Remove the env file on shutdown.
fn cleanup_env_file() {
    let path = env_file_path();
    if std::fs::remove_file(&path).is_ok() {
        info!("Removed env file {}", path);
    }
}

/// Remove the Wayland socket and lock file on shutdown.
fn cleanup_wayland_socket(socket_name: &std::ffi::OsStr) {
    let runtime_dir = env::var("XDG_RUNTIME_DIR")
        .unwrap_or_else(|_| format!("/run/user/{}", unsafe { libc::getuid() }));
    let name = socket_name.to_string_lossy();
    let sock = format!("{}/{}", runtime_dir, name);
    let lock = format!("{}.lock", sock);
    if std::fs::remove_file(&sock).is_ok() {
        info!("Removed socket {}", sock);
    }
    if std::fs::remove_file(&lock).is_ok() {
        info!("Removed lock {}", lock);
    }
}
