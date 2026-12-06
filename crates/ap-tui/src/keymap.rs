//! Default key bindings for the foundation shell.
//!
//! Phase 4 task T02 replaces this fixed map with a configurable keymap; the
//! action vocabulary stays the same.

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

use crate::action::Action;
use crate::state::Workspace;

/// Maps one key press to an action, or `None` when the key is unbound.
///
/// Key-release events are ignored so a terminal that reports both phases (the
/// Windows console does) never fires an action twice.
#[must_use]
pub fn action_for_key(key: KeyEvent) -> Option<Action> {
    if key.kind != KeyEventKind::Press {
        return None;
    }
    if key.modifiers.contains(KeyModifiers::CONTROL) {
        return (key.code == KeyCode::Char('c')).then_some(Action::Quit);
    }
    match key.code {
        KeyCode::Char('q') => Some(Action::Quit),
        KeyCode::Char(']') => Some(Action::NextWorkspace),
        KeyCode::Char('[') => Some(Action::PrevWorkspace),
        KeyCode::Tab => Some(Action::FocusNextPane),
        KeyCode::BackTab => Some(Action::FocusPrevPane),
        KeyCode::F(1) | KeyCode::Char('?') => Some(Action::ToggleHelp),
        KeyCode::Esc => Some(Action::Dismiss),
        KeyCode::Char(character) => workspace_for(character).map(Action::SelectWorkspace),
        _ => None,
    }
}

/// The workspace a letter jumps to, case-insensitively.
fn workspace_for(character: char) -> Option<Workspace> {
    match character.to_ascii_lowercase() {
        'r' => Some(Workspace::Research),
        'm' => Some(Workspace::Markets),
        'e' => Some(Workspace::Execution),
        'i' => Some(Workspace::Intelligence),
        'g' => Some(Workspace::Governance),
        _ => None,
    }
}
