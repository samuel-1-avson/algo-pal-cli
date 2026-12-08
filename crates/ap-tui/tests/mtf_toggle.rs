//! The `f` key toggles the Markets 2x2 MTF grid: the default binding, the on and
//! off state, and the toast that says which way it went.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use ap_tui::keymap::Keymap;
use ap_tui::{Action, AppState, ToastSeverity, reduce};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

/// Whether the exec log holds an entry with `severity` whose text has `needle`.
fn logged(state: &AppState, severity: ToastSeverity, needle: &str) -> bool {
    state.chrome().log.iter().any(|entry| {
        entry.text.contains(needle) && matches!(entry.severity, Some(found) if found == severity)
    })
}

#[test]
fn f_is_bound_to_the_mtf_toggle() {
    let keymap = Keymap::default();
    assert_eq!(
        keymap.action_for(KeyEvent::new(KeyCode::Char('f'), KeyModifiers::NONE)),
        Some(Action::ToggleMtfGrid)
    );
}

#[test]
fn f_turns_the_grid_on_and_off_with_a_toast_each_way() {
    let mut state = AppState::new();
    assert!(!state.data().mtf.enabled, "the grid starts off");

    let _ = reduce(&mut state, Action::ToggleMtfGrid);
    assert!(state.data().mtf.enabled, "the first f turns the grid on");
    assert!(logged(&state, ToastSeverity::Info, "grid: ON"));

    let effects = reduce(&mut state, Action::ToggleMtfGrid);
    assert!(!state.data().mtf.enabled, "the second f turns it off");
    assert!(effects.is_empty(), "turning off requests no candles");
    assert!(logged(&state, ToastSeverity::Info, "grid: OFF"));
}
