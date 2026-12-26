//! iVnc - WebRTC streaming core
//!
//! A high-performance WebRTC streaming solution using smithay Wayland compositor and GStreamer.

pub mod agent;
pub mod apps;
pub mod audio;
pub mod capabilities;
pub mod clipboard;
pub mod compositor;
pub mod config;
pub mod console_config;
pub mod display;
pub mod file_upload;
pub mod gstreamer;
pub mod input;
pub mod paths;
pub mod proxy_panel;
pub mod remote;
pub mod runtime_settings;
pub mod secrets;
pub mod shell_profile;
pub mod terminal;
pub mod transport;
pub mod uplink;
pub mod web;
pub mod webrtc;

// Re-exports
pub use config::{Config, HardwareEncoder, VideoCodec, WebRTCConfig};
pub use gstreamer::{PipelineConfig, VideoPipeline};
pub use input::{InputEvent, InputEventData};
pub use webrtc::{SessionManager, SignalingMessage};
