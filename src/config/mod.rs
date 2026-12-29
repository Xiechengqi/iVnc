//! Configuration management for ivnc

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub mod ui;

/// Video codec selection for WebRTC streaming
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum VideoCodec {
    #[default]
    H264,
    VP8,
    VP9,
    AV1,
}

impl VideoCodec {
    pub fn as_str(&self) -> &'static str {
        match self {
            VideoCodec::H264 => "h264",
            VideoCodec::VP8 => "vp8",
            VideoCodec::VP9 => "vp9",
            VideoCodec::AV1 => "av1",
        }
    }
}

/// Hardware encoder selection
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum HardwareEncoder {
    #[default]
    Auto,
    Software,
    Vaapi, // Intel VA-API
    Nvenc, // NVIDIA NVENC
    Qsv,   // Intel Quick Sync
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Config {
    /// Server configuration
    #[serde(default)]
    pub server: ServerConfig,

    /// Display configuration
    #[serde(default)]
    pub display: DisplayConfig,

    /// HTTP configuration
    #[serde(default)]
    pub http: HttpConfig,

    /// Encoding configuration
    #[serde(default)]
    pub encoding: EncodingConfig,

    /// Input configuration
    #[serde(default)]
    pub input: InputConfig,

    /// Audio configuration
    #[serde(default)]
    pub audio: AudioConfig,

    /// Browser media input, independent from desktop audio output.
    #[serde(default)]
    pub uplink: UplinkConfig,

    /// Logging configuration
    #[serde(default)]
    pub logging: LoggingConfig,

    /// WebRTC configuration
    #[serde(default)]
    pub webrtc: WebRTCConfig,

    /// Built-in browser terminal configuration
    #[serde(default)]
    pub terminal: TerminalConfig,

    /// AI operation configuration
    #[serde(default)]
    pub agent: AgentConfig,

    /// Browser toolbar and local management feature gates
    #[serde(default)]
    pub ui_features: UiFeaturesConfig,

    /// Loading of $HOME/.profile and $HOME/.bashrc for apps and the terminal
    #[serde(default)]
    pub shell_profile: ShellProfileConfig,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CameraMode {
    Off,
    Isolated,
    TrustedShared,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct UplinkConfig {
    pub enabled: bool,
    pub microphone: bool,
    pub camera: CameraMode,
    pub camera_devices: Vec<String>,
    pub allow_remote: bool,
}

impl Default for UplinkConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            microphone: true,
            camera: CameraMode::Isolated,
            camera_devices: Vec::new(),
            allow_remote: true,
        }
    }
}

/// Source the user's shell profile files before managed commands. Both flags
/// are on by default; setting either to false restores the previous isolated,
/// deterministic behaviour for that surface.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShellProfileConfig {
    #[serde(default = "default_shell_profile")]
    pub apps: bool,
    #[serde(default = "default_shell_profile")]
    pub terminal: bool,
}

impl Default for ShellProfileConfig {
    fn default() -> Self {
        Self {
            apps: default_shell_profile(),
            terminal: default_shell_profile(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerConfig {
    /// Run in foreground
    #[serde(default)]
    pub foreground: bool,

    /// PID file path
    #[serde(default = "default_pidfile")]
    pub pidfile: PathBuf,

    /// User to run as (for privilege dropping)
    #[serde(default)]
    pub user: Option<String>,

    /// Group to run as
    #[serde(default)]
    pub group: Option<String>,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            foreground: false,
            pidfile: default_pidfile(),
            user: None,
            group: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DisplayConfig {
    /// Prevent runtime desktop-resolution changes.
    #[serde(default)]
    pub locked: bool,
    /// Screen width in pixels
    #[serde(default = "default_display_width")]
    pub width: u32,

    /// Screen height in pixels
    #[serde(default = "default_display_height")]
    pub height: u32,

    /// Physical pixels per logical Wayland pixel.
    #[serde(default = "crate::display::default_scale")]
    pub scale: f64,

    /// Refresh rate in Hz
    #[serde(default = "default_refresh_rate")]
    pub refresh_rate: u32,
}

impl Default for DisplayConfig {
    fn default() -> Self {
        Self {
            locked: false,
            width: default_display_width(),
            height: default_display_height(),
            scale: crate::display::default_scale(),
            refresh_rate: default_refresh_rate(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HttpConfig {
    /// HTTP bind address
    #[serde(default = "default_http_host")]
    pub host: String,

    /// HTTP port for health checks
    #[serde(default = "default_http_port")]
    pub port: u16,

    /// CORS origin
    #[serde(default)]
    pub cors_origin: Option<String>,

    /// Enable browser-session authentication and explicit HTTP Basic clients.
    #[serde(default = "default_basic_auth_enabled")]
    pub basic_auth_enabled: bool,

    /// Basic auth username
    #[serde(default = "default_basic_auth_user")]
    pub basic_auth_user: String,

    /// Basic auth password
    #[serde(default = "default_basic_auth_password")]
    pub basic_auth_password: String,

    /// Browser-session idle timeout; page refreshes do not end a session.
    #[serde(default = "default_auth_session_idle_seconds")]
    pub auth_session_idle_seconds: u64,

    /// Absolute browser-session lifetime. Sessions are held in memory only.
    #[serde(default = "default_auth_session_max_seconds")]
    pub auth_session_max_seconds: u64,

    /// Only these TCP peers may supply the client IP through X-Forwarded-For.
    /// Empty by default; forwarded headers never affect Origin/TLS validation.
    #[serde(default)]
    pub trusted_proxy_cidrs: Vec<String>,

    /// Enable TLS with self-signed certificate (set via --tls CLI flag)
    #[serde(default)]
    pub tls: bool,
}

impl Default for HttpConfig {
    fn default() -> Self {
        Self {
            host: default_http_host(),
            port: default_http_port(),
            cors_origin: None,
            basic_auth_enabled: default_basic_auth_enabled(),
            basic_auth_user: default_basic_auth_user(),
            basic_auth_password: default_basic_auth_password(),
            auth_session_idle_seconds: default_auth_session_idle_seconds(),
            auth_session_max_seconds: default_auth_session_max_seconds(),
            trusted_proxy_cidrs: Vec::new(),
            tls: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EncodingConfig {
    /// Target FPS
    #[serde(default = "default_target_fps")]
    pub target_fps: u32,

    /// Maximum FPS
    #[serde(default = "default_max_fps")]
    pub max_fps: u32,
}

impl Default for EncodingConfig {
    fn default() -> Self {
        Self {
            target_fps: default_target_fps(),
            max_fps: default_max_fps(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InputConfig {
    /// Enable keyboard input
    #[serde(default = "default_enable_keyboard")]
    pub enable_keyboard: bool,

    /// Enable mouse input
    #[serde(default = "default_enable_mouse")]
    pub enable_mouse: bool,

    /// Enable clipboard sync
    #[serde(default = "default_enable_clipboard")]
    pub enable_clipboard: bool,

    /// Enable binary clipboard sync
    #[serde(default = "default_enable_clipboard")]
    pub enable_binary_clipboard: bool,

    /// Enable command execution from client messages
    #[serde(default)]
    pub enable_commands: bool,

    /// Allowed file transfer directions ("upload", "download")
    #[serde(default = "default_file_transfers")]
    pub file_transfers: Vec<String>,

    /// Directory to store uploaded files
    #[serde(default = "default_upload_dir")]
    pub upload_dir: String,

    /// Mouse sensitivity multiplier
    #[serde(default = "default_mouse_sensitivity")]
    pub mouse_sensitivity: f64,
}

impl Default for InputConfig {
    fn default() -> Self {
        Self {
            enable_keyboard: default_enable_keyboard(),
            enable_mouse: default_enable_mouse(),
            enable_clipboard: default_enable_clipboard(),
            enable_binary_clipboard: true,
            enable_commands: false,
            file_transfers: default_file_transfers(),
            upload_dir: default_upload_dir(),
            mouse_sensitivity: default_mouse_sensitivity(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioConfig {
    /// Enable audio streaming
    pub enabled: bool,

    /// Sample rate (Hz)
    pub sample_rate: u32,

    /// Channel count
    pub channels: u16,

    /// Bitrate (bps)
    pub bitrate: u32,
}

impl Default for AudioConfig {
    fn default() -> Self {
        Self {
            enabled: cfg!(feature = "pulseaudio"),
            sample_rate: 48_000,
            channels: 2,
            bitrate: 128_000,
        }
    }
}

/// WebRTC streaming configuration
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WebRTCConfig {
    /// Enable WebRTC streaming (if false, falls back to WebSocket mode)
    pub enabled: bool,

    /// Force TCP-only ICE/WebRTC behavior
    #[serde(default = "default_tcp_only")]
    pub tcp_only: bool,

    /// Public candidate address (e.g., "1.2.3.4:8008") for ICE-TCP
    #[serde(default)]
    pub public_candidate: Option<String>,

    /// Allow candidate override from Host header
    #[serde(default = "default_candidate_from_host_header")]
    pub candidate_from_host_header: bool,

    /// Video codec selection
    #[serde(default)]
    pub video_codec: VideoCodec,

    /// Target video bitrate in kbps
    #[serde(default = "default_video_bitrate")]
    pub video_bitrate: u32,

    /// Maximum video bitrate in kbps
    #[serde(default = "default_video_bitrate_max")]
    pub video_bitrate_max: u32,

    /// Minimum video bitrate in kbps
    #[serde(default = "default_video_bitrate_min")]
    pub video_bitrate_min: u32,

    /// Hardware encoder preference
    #[serde(default)]
    pub hardware_encoder: HardwareEncoder,

    /// GStreamer pipeline latency in ms
    #[serde(default = "default_pipeline_latency_ms")]
    pub pipeline_latency_ms: u32,

    /// Keyframe interval in frames
    #[serde(default = "default_keyframe_interval")]
    pub keyframe_interval: u32,
}

impl Default for WebRTCConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            tcp_only: true,
            public_candidate: None,
            candidate_from_host_header: true,
            video_codec: VideoCodec::H264,
            video_bitrate: 8000, // 8 Mbps default (screen content needs higher bitrate)
            video_bitrate_max: 16000, // 16 Mbps max
            video_bitrate_min: 1000, // 1 Mbps min
            hardware_encoder: HardwareEncoder::Auto,
            pipeline_latency_ms: 50,
            keyframe_interval: 60,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TerminalConfig {
    /// Enable the browser-based interactive terminal
    #[serde(default = "default_terminal_enabled")]
    pub enabled: bool,

    /// Shell path to spawn for new terminal sessions
    #[serde(default = "default_terminal_shell")]
    pub shell: String,

    /// Working directory for new terminal sessions
    #[serde(default = "default_terminal_cwd")]
    pub cwd: String,

    /// Environment TERM value for spawned shell
    #[serde(default = "default_terminal_term")]
    pub term: String,
}

impl Default for TerminalConfig {
    fn default() -> Self {
        Self {
            enabled: default_terminal_enabled(),
            shell: default_terminal_shell(),
            cwd: default_terminal_cwd(),
            term: default_terminal_term(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentConfig {
    /// Enable browser-controlled AI operation and its management API.
    #[serde(default = "default_agent_enabled")]
    pub enabled: bool,
}

impl Default for AgentConfig {
    fn default() -> Self {
        Self {
            enabled: default_agent_enabled(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UiFeaturesConfig {
    /// Show and allow the browser terminal.
    #[serde(default = "default_ui_feature_enabled")]
    pub terminal_enabled: bool,

    /// Allow the built-in Miao background app and show its proxy panel entry.
    #[serde(default = "default_ui_feature_enabled")]
    pub proxy_enabled: bool,

    /// Show the remote console entry and allow remote console APIs.
    /// When false, console/admin APIs remain available only from loopback.
    #[serde(default = "default_ui_feature_enabled")]
    pub console_enabled: bool,
}

impl Default for UiFeaturesConfig {
    fn default() -> Self {
        Self {
            terminal_enabled: default_ui_feature_enabled(),
            proxy_enabled: default_ui_feature_enabled(),
            console_enabled: default_ui_feature_enabled(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LoggingConfig {
    /// Log level
    #[serde(default = "default_log_level")]
    pub level: String,

    /// Log file path
    #[serde(default)]
    pub logfile: Option<PathBuf>,

    /// Log format
    #[serde(default = "default_log_format")]
    pub format: String,
}

impl Default for LoggingConfig {
    fn default() -> Self {
        Self {
            level: default_log_level(),
            logfile: None,
            format: default_log_format(),
        }
    }
}

impl Config {
    /// Load configuration from TOML file
    pub fn load(path: &PathBuf) -> Result<Self, Box<dyn std::error::Error>> {
        if !path.exists() {
            return Ok(Config::default());
        }

        let content = std::fs::read_to_string(path)?;
        let config: Config = toml::from_str(&content)?;
        Ok(config)
    }

    /// Validate configuration
    pub fn validate(&self) -> Result<(), Box<dyn std::error::Error>> {
        if self
            .server
            .user
            .as_ref()
            .is_some_and(|v| !v.trim().is_empty())
            || self
                .server
                .group
                .as_ref()
                .is_some_and(|v| !v.trim().is_empty())
        {
            return Err("server.user/server.group privilege dropping is not implemented. Run iVnc as the intended user through your service manager (User=/Group=), with its own HOME and XDG_RUNTIME_DIR.".into());
        }
        if self.display.width == 0 || self.display.height == 0 {
            return Err("Display dimensions must be non-zero".into());
        }

        crate::display::Desktop::new(self.display.width, self.display.height, self.display.scale)
            .validate()?;

        if self.encoding.target_fps > self.encoding.max_fps {
            return Err("Target FPS cannot exceed max FPS".into());
        }

        if self.http.basic_auth_enabled && self.http.basic_auth_password.is_empty() {
            return Err("Basic auth is enabled but password is empty".into());
        }

        if self.http.auth_session_idle_seconds == 0
            || self.http.auth_session_idle_seconds > self.http.auth_session_max_seconds
            || self.http.auth_session_max_seconds > 365 * 24 * 3600
        {
            return Err(
                "Browser session timeouts must satisfy 0 < idle <= maximum <= one year".into(),
            );
        }

        for entry in &self.input.file_transfers {
            let value = entry.trim().to_ascii_lowercase();
            if value.is_empty() || value == "none" {
                continue;
            }
            if value != "upload" && value != "download" {
                return Err("Input file_transfers must contain \"upload\" or \"download\"".into());
            }
        }

        if !self.webrtc.tcp_only {
            return Err("WebRTC tcp_only must be true in this build".into());
        }

        if let Some(ref candidate) = self.webrtc.public_candidate {
            if candidate.parse::<std::net::SocketAddr>().is_err() {
                return Err("WebRTC public_candidate must be in ip:port format".into());
            }
        }

        if self.audio.enabled {
            if self.audio.sample_rate == 0 {
                return Err("Audio sample rate must be non-zero".into());
            }
            if self.audio.channels == 0 || self.audio.channels > 2 {
                return Err("Audio channels must be 1 or 2".into());
            }
            if self.audio.bitrate == 0 {
                return Err("Audio bitrate must be non-zero".into());
            }
        }

        if self.terminal.enabled {
            if self.terminal.shell.trim().is_empty() {
                return Err("Terminal shell must not be empty".into());
            }
            if self.terminal.cwd.trim().is_empty() {
                return Err("Terminal cwd must not be empty".into());
            }
            if self.terminal.term.trim().is_empty() {
                return Err("Terminal TERM must not be empty".into());
            }
        }

        // WebRTC validation
        if self.webrtc.enabled {
            if self.webrtc.video_bitrate == 0 {
                return Err("WebRTC video bitrate must be non-zero".into());
            }
            if self.webrtc.video_bitrate_min > self.webrtc.video_bitrate {
                return Err("WebRTC min bitrate cannot exceed target bitrate".into());
            }
            if self.webrtc.video_bitrate > self.webrtc.video_bitrate_max {
                return Err("WebRTC target bitrate cannot exceed max bitrate".into());
            }
            if self.webrtc.keyframe_interval == 0 {
                return Err("WebRTC keyframe interval must be non-zero".into());
            }
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::Config;

    #[test]
    fn validate_rejects_invalid_dimensions() {
        let mut cfg = Config::default();
        cfg.display.width = 0;
        assert!(cfg.validate().is_err());
        for scale in ["nan", "inf", "0.99", "3.1", "2.5"] {
            let cfg: Config =
                toml::from_str(&format!("[display]\nwidth=640\nheight=480\nscale={scale}"))
                    .unwrap();
            assert!(cfg.validate().is_err());
        }
    }

    #[test]
    fn validate_audio_requires_channels() {
        let mut cfg = Config::default();
        cfg.audio.enabled = true;
        cfg.audio.channels = 3;
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn deserialize_partial_config_uses_defaults() {
        let cfg: Config = toml::from_str(
            r#"
[display]
width = 1280
height = 720

[http]
port = 9000
"#,
        )
        .expect("partial config should deserialize");

        assert_eq!(cfg.display.width, 1280);
        assert_eq!(cfg.display.height, 720);
        assert_eq!(cfg.display.scale, 1.0);
        assert_eq!(cfg.display.refresh_rate, 60);
        assert_eq!(cfg.http.host, "0.0.0.0");
        assert_eq!(cfg.http.port, 9000);
        assert_eq!(cfg.http.auth_session_idle_seconds, 86400);
        assert_eq!(cfg.http.auth_session_max_seconds, 604800);
        assert_eq!(cfg.server.pidfile, crate::paths::default_pidfile());
        assert!(cfg.terminal.enabled);
        assert_eq!(cfg.terminal.shell, "/bin/bash");
        assert!(cfg.agent.enabled);
        let cfg: Config = toml::from_str("[agent]\nenabled = false").unwrap();
        assert!(!cfg.agent.enabled);
    }

    #[test]
    fn browser_session_lifetimes_must_be_positive_ordered_and_bounded() {
        for (idle, maximum) in [(0, 10), (10, 0), (11, 10), (1, 365 * 24 * 3600 + 1)] {
            let mut cfg = Config::default();
            cfg.http.auth_session_idle_seconds = idle;
            cfg.http.auth_session_max_seconds = maximum;
            assert!(cfg.validate().is_err());
        }
        let mut cfg = Config::default();
        cfg.http.auth_session_idle_seconds = 1;
        cfg.http.auth_session_max_seconds = 1;
        assert!(cfg.validate().is_ok());
    }

    #[test]
    fn example_config_deserializes() {
        let cfg: Config = toml::from_str(include_str!("../../config.example.toml"))
            .expect("example config should deserialize");

        assert_eq!(cfg.display.width, 1920);
        assert_eq!(cfg.display.height, 1080);
        assert_eq!(cfg.display.refresh_rate, 60);
        assert_eq!(cfg.http.host, "0.0.0.0");
        assert!(cfg.agent.enabled);
    }

    #[test]
    fn unsupported_privilege_settings_cannot_silently_keep_root() {
        for setting in ["user = 'ubuntu'", "group = 'ubuntu'"] {
            let cfg: Config = toml::from_str(&format!("[server]\n{setting}")).unwrap();
            assert!(cfg
                .validate()
                .unwrap_err()
                .to_string()
                .contains("privilege dropping is not implemented"));
        }
        Config::default().validate().unwrap();
    }
}

fn default_pidfile() -> PathBuf {
    crate::paths::default_pidfile()
}

fn default_display_width() -> u32 {
    1920
}
fn default_display_height() -> u32 {
    1080
}
fn default_refresh_rate() -> u32 {
    60
}
fn default_http_port() -> u16 {
    8008
}
fn default_target_fps() -> u32 {
    30
}
fn default_max_fps() -> u32 {
    60
}
fn default_enable_keyboard() -> bool {
    true
}
fn default_enable_mouse() -> bool {
    true
}
fn default_enable_clipboard() -> bool {
    true
}
fn default_mouse_sensitivity() -> f64 {
    1.0
}

fn default_auth_session_idle_seconds() -> u64 {
    24 * 3600
}
fn default_auth_session_max_seconds() -> u64 {
    7 * 24 * 3600
}

fn default_basic_auth_enabled() -> bool {
    true
}

fn default_tcp_only() -> bool {
    true
}

fn default_candidate_from_host_header() -> bool {
    true
}

fn default_basic_auth_user() -> String {
    "user".to_string()
}

fn default_basic_auth_password() -> String {
    "mypasswd".to_string()
}

fn default_http_host() -> String {
    "0.0.0.0".to_string()
}

fn default_file_transfers() -> Vec<String> {
    vec!["upload".to_string(), "download".to_string()]
}

fn default_upload_dir() -> String {
    crate::paths::default_upload_dir_string()
}

fn default_log_level() -> String {
    "info".to_string()
}

fn default_log_format() -> String {
    "json".to_string()
}

fn default_video_bitrate() -> u32 {
    8000
}
fn default_video_bitrate_max() -> u32 {
    16000
}
fn default_video_bitrate_min() -> u32 {
    1000
}
fn default_pipeline_latency_ms() -> u32 {
    50
}
fn default_keyframe_interval() -> u32 {
    60
}

fn default_terminal_enabled() -> bool {
    true
}

fn default_terminal_shell() -> String {
    "/bin/bash".to_string()
}

fn default_terminal_cwd() -> String {
    "/root".to_string()
}

fn default_terminal_term() -> String {
    "xterm-256color".to_string()
}

fn default_ui_feature_enabled() -> bool {
    true
}

fn default_agent_enabled() -> bool {
    true
}

fn default_shell_profile() -> bool {
    true
}
