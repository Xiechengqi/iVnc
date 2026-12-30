//! HTTP server for health checks and metrics
//!
//! Provides a lightweight HTTP server for monitoring.

mod access;
pub mod auth;
pub mod shared;
pub use shared::SharedState;

pub(crate) mod downloads;
pub mod embedded_assets;
pub(crate) mod notifications;

mod github_update;
pub mod http_server;
mod proxy_cookies;
pub use http_server::run_http_server_with_webrtc;
pub mod window_preview;
