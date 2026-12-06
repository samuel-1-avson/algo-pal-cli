//! Ratatui terminal user interface.
//!
//! Phase 4 builds the TUI against an [`ap_api::ApiClient`] trait object. Until
//! the daemon exists, [`InProcessClient`] answers the calls from the local
//! history store and the pure backtester; the shell and reducer never learn
//! which client they got.
//!
//! The architecture is Elm-style (`TARGET_ARCHITECTURE` §9.4):
//!
//! ```text
//! key event → Action → reduce(state, action) → Vec<Effect>
//!                    ↘ AppState → render(frame, state)
//! ```
//!
//! `reduce` and `render` are pure. The shell in [`app`] owns the terminal,
//! restores it on drop and on panic, and blocks only on `crossterm` events,
//! never on I/O inside a render pass.

#![warn(missing_docs)]

pub mod action;
pub mod app;
pub mod client;
pub mod keymap;
pub mod reduce;
pub mod render;
pub mod state;

pub use action::Action;
pub use app::{TerminalSession, draw_frame, run};
pub use client::InProcessClient;
pub use reduce::{Effect, reduce};
pub use state::{AppState, ConnectionState, Mode, PaneId, PaneState, StatusState, Workspace};

use std::io;

/// Errors returned by the TUI shell itself.
///
/// API failures are not shell errors: [`run`] records them in the status bar so
/// the interface still opens when the data source is unavailable.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum TuiError {
    /// The terminal could not be initialized, drawn, or read.
    #[error("terminal I/O failed: {0}")]
    Io(#[from] io::Error),
}
