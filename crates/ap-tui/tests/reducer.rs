//! Reducer behaviour: pure transitions over the state tree.
//!
//! Every test drives `reduce` directly; no terminal, no clock, no filesystem.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use ap_tui::{Action, AppState, Effect, PaneId, Workspace, reduce};

/// Applies an action whose effects the test does not inspect.
fn apply(state: &mut AppState, action: Action) {
    let _ = reduce(state, action);
}

#[test]
fn a_fresh_session_starts_in_research_with_three_panes() {
    let state = AppState::new();
    assert_eq!(state.workspace(), Workspace::Research);
    assert_eq!(state.focus(), PaneId::new(0));
    assert_eq!(state.panes().len(), 3);
    assert!(state.is_running());
    assert!(state.is_dirty());
    assert!(!state.help_visible());
}

#[test]
fn next_workspace_cycles_through_all_five_and_wraps() {
    let mut state = AppState::new();
    let mut seen = vec![state.workspace()];
    for _ in 0..4 {
        let effects = reduce(&mut state, Action::NextWorkspace);
        assert!(effects.is_empty());
        seen.push(state.workspace());
    }
    assert_eq!(
        seen,
        vec![
            Workspace::Research,
            Workspace::Markets,
            Workspace::Execution,
            Workspace::Intelligence,
            Workspace::Governance,
        ]
    );

    apply(&mut state, Action::NextWorkspace);
    assert_eq!(state.workspace(), Workspace::Research);
}

#[test]
fn previous_workspace_reverses_and_wraps() {
    let mut state = AppState::new();
    apply(&mut state, Action::PrevWorkspace);
    assert_eq!(state.workspace(), Workspace::Governance);
    apply(&mut state, Action::PrevWorkspace);
    assert_eq!(state.workspace(), Workspace::Intelligence);
}

#[test]
fn selecting_a_workspace_replaces_the_panes_and_resets_focus() {
    let mut state = AppState::new();
    apply(&mut state, Action::FocusNextPane);
    assert_eq!(state.focus(), PaneId::new(1));

    apply(&mut state, Action::SelectWorkspace(Workspace::Markets));
    assert_eq!(state.workspace(), Workspace::Markets);
    assert_eq!(state.focus(), PaneId::new(0));
    let titles: Vec<&str> = state.panes().iter().map(|pane| pane.title).collect();
    assert_eq!(
        titles,
        vec!["Watchlist", "Chart", "Order Book", "News", "Calendar"]
    );
}

#[test]
fn selecting_the_current_workspace_is_a_no_op() {
    let mut state = AppState::new();
    state.mark_clean();

    apply(&mut state, Action::SelectWorkspace(Workspace::Research));
    assert!(!state.is_dirty(), "nothing changed, so nothing to redraw");
}

#[test]
fn focus_wraps_in_both_directions() {
    let mut state = AppState::new();

    apply(&mut state, Action::FocusNextPane);
    apply(&mut state, Action::FocusNextPane);
    assert_eq!(state.focus(), PaneId::new(2));
    apply(&mut state, Action::FocusNextPane);
    assert_eq!(state.focus(), PaneId::new(0));

    apply(&mut state, Action::FocusPrevPane);
    assert_eq!(state.focus(), PaneId::new(2));
    apply(&mut state, Action::FocusPrevPane);
    assert_eq!(state.focus(), PaneId::new(1));
}

#[test]
fn help_toggles_off_and_on_and_dismiss_closes_it() {
    let mut state = AppState::new();

    apply(&mut state, Action::ToggleHelp);
    assert!(state.help_visible());
    apply(&mut state, Action::ToggleHelp);
    assert!(!state.help_visible());

    apply(&mut state, Action::ToggleHelp);
    apply(&mut state, Action::Dismiss);
    assert!(!state.help_visible());
}

#[test]
fn dismiss_without_an_overlay_does_not_dirty_the_state() {
    let mut state = AppState::new();
    state.mark_clean();
    apply(&mut state, Action::Dismiss);
    assert!(!state.is_dirty());
}

#[test]
fn quit_stops_the_loop_and_returns_the_quit_effect() {
    let mut state = AppState::new();
    let effects = reduce(&mut state, Action::Quit);

    assert_eq!(effects, vec![Effect::Quit]);
    assert!(!state.is_running());
    assert!(state.is_dirty(), "the final frame may still need a redraw");
}

#[test]
fn every_visible_transition_marks_the_state_dirty() {
    let mut state = AppState::new();

    for action in [
        Action::NextWorkspace,
        Action::PrevWorkspace,
        Action::FocusNextPane,
        Action::FocusPrevPane,
        Action::ToggleHelp,
    ] {
        state.mark_clean();
        apply(&mut state, action.clone());
        assert!(state.is_dirty(), "{action:?} should request a redraw");
    }
}
