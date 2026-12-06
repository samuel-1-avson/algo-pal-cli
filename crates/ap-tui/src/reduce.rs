//! The pure reducer: `(AppState, Action) → (AppState, Vec<Effect>)`.
//!
//! The function has no I/O and no clock. It mutates `state` and returns the
//! effects the shell must perform; it never performs one itself. That split is
//! what makes every UI transition a plain unit test.

// The module and its central function intentionally share a name.
#![allow(clippy::module_name_repetitions)]

use crate::action::Action;
use crate::state::AppState;

/// A side effect the shell must perform after a reduction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Effect {
    /// Leave the event loop and restore the terminal.
    Quit,
}

/// Applies `action` to `state` and returns the effects to run.
///
/// Every action that can change what is on screen marks the state dirty, so
/// the shell knows to redraw. A no-op action leaves both the state and the
/// dirty flag untouched.
#[must_use]
pub fn reduce(state: &mut AppState, action: Action) -> Vec<Effect> {
    match action {
        Action::Quit => {
            state.stop();
            vec![Effect::Quit]
        }
        Action::NextWorkspace => {
            let next = state.workspace().next();
            state.set_workspace(next);
            Vec::new()
        }
        Action::PrevWorkspace => {
            let previous = state.workspace().previous();
            state.set_workspace(previous);
            Vec::new()
        }
        Action::SelectWorkspace(workspace) => {
            state.set_workspace(workspace);
            Vec::new()
        }
        Action::FocusNextPane => {
            state.focus_next();
            Vec::new()
        }
        Action::FocusPrevPane => {
            state.focus_previous();
            Vec::new()
        }
        Action::ToggleHelp => {
            let visible = !state.help_visible();
            state.set_help_visible(visible);
            Vec::new()
        }
        Action::Dismiss => {
            state.set_help_visible(false);
            Vec::new()
        }
    }
}
