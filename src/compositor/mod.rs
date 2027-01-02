//! Wayland compositor module based on smithay
//!
//! Provides an embedded headless Wayland compositor using smithay's
//! Pixman software renderer for zero-copy frame capture.

pub mod agent_seat;
pub mod clipboard;
pub mod coordinates;
pub mod cursor;
pub mod extensions;
pub mod grabs;
pub mod handlers;
pub mod headless;
pub mod observer;
pub mod sharp;
pub mod state;
pub mod text_input;
pub mod view;
pub mod windows;

pub use headless::HeadlessBackend;
pub use state::Compositor;
