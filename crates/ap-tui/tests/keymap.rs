//! Default keymap behaviour.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use ap_tui::keymap::action_for_key;
use ap_tui::{Action, Workspace};
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

fn press(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

#[test]
fn plain_navigation_keys_map_to_actions() {
    assert_eq!(
        action_for_key(press(KeyCode::Char('q'))),
        Some(Action::Quit)
    );
    assert_eq!(
        action_for_key(press(KeyCode::Char(']'))),
        Some(Action::NextWorkspace)
    );
    assert_eq!(
        action_for_key(press(KeyCode::Char('['))),
        Some(Action::PrevWorkspace)
    );
    assert_eq!(
        action_for_key(press(KeyCode::Tab)),
        Some(Action::FocusNextPane)
    );
    assert_eq!(
        action_for_key(press(KeyCode::BackTab)),
        Some(Action::FocusPrevPane)
    );
    assert_eq!(
        action_for_key(press(KeyCode::F(1))),
        Some(Action::ToggleHelp)
    );
    assert_eq!(
        action_for_key(press(KeyCode::Char('?'))),
        Some(Action::ToggleHelp)
    );
    assert_eq!(action_for_key(press(KeyCode::Esc)), Some(Action::Dismiss));
}

#[test]
fn control_c_quits_and_other_control_keys_are_unbound() {
    let quit = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
    assert_eq!(action_for_key(quit), Some(Action::Quit));

    let unbound = KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL);
    assert_eq!(action_for_key(unbound), None);
}

#[test]
fn workspace_letters_are_case_insensitive() {
    assert_eq!(
        action_for_key(press(KeyCode::Char('r'))),
        Some(Action::SelectWorkspace(Workspace::Research))
    );
    assert_eq!(
        action_for_key(press(KeyCode::Char('M'))),
        Some(Action::SelectWorkspace(Workspace::Markets))
    );
    assert_eq!(
        action_for_key(press(KeyCode::Char('e'))),
        Some(Action::SelectWorkspace(Workspace::Execution))
    );
    assert_eq!(
        action_for_key(press(KeyCode::Char('i'))),
        Some(Action::SelectWorkspace(Workspace::Intelligence))
    );
    assert_eq!(
        action_for_key(press(KeyCode::Char('G'))),
        Some(Action::SelectWorkspace(Workspace::Governance))
    );
}

#[test]
fn f6_cycles_research_report_tabs() {
    assert_eq!(
        action_for_key(press(KeyCode::F(6))),
        Some(Action::CycleResearchTab)
    );
}

#[test]
fn release_events_and_unknown_keys_are_ignored() {
    let release = KeyEvent {
        kind: KeyEventKind::Release,
        ..press(KeyCode::Char('q'))
    };
    assert_eq!(action_for_key(release), None);
    assert_eq!(
        action_for_key(press(KeyCode::Char('y'))),
        Some(Action::CopyFocused),
        "`y` copies the focused view (UI-T08)"
    );
    assert_eq!(action_for_key(press(KeyCode::Insert)), None);
}
