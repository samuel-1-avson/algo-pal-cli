//! User intent produced by the keymap and consumed by the reducer.
//!
//! `Action` is the single input of [`crate::reduce::reduce`]. Effects on the
//! outside world (quitting, later RPC calls) come back as
//! [`crate::reduce::Effect`] values instead of happening in the reducer, which
//! keeps the transition function pure and testable.

// The module and its central type intentionally share a name.
#![allow(clippy::module_name_repetitions)]

use crate::state::Workspace;

/// One state transition request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Action {
    /// Leave the TUI.
    Quit,
    /// Move to the next workspace.
    NextWorkspace,
    /// Move to the previous workspace.
    PrevWorkspace,
    /// Jump directly to a workspace.
    SelectWorkspace(Workspace),
    /// Focus the next pane in the current workspace.
    FocusNextPane,
    /// Focus the previous pane in the current workspace.
    FocusPrevPane,
    /// Show or hide the help overlay.
    ToggleHelp,
    /// Close the topmost modal surface, if any.
    Dismiss,
}
