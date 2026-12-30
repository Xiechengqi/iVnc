//! Application management module.
//!
//! Manages background services and desktop applications.

pub mod api;
pub mod app;
pub mod chrome;
pub mod compat;
pub mod datadir;
pub mod desktop;
pub mod desktop_entry;
pub mod error;
mod installed;
pub mod launch;
mod market;
pub use market::check as check_market;
pub mod native;
pub mod process;
pub mod service_process;
pub(crate) mod skills;
pub mod state_recovery;
pub mod store;
pub mod web_config;
