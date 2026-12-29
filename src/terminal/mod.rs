//! Browser-based interactive terminal.

mod history;
mod pty;
mod session;
pub mod ws;

pub use session::Registry;
